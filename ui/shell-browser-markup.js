/* ---- 스크린샷 마크업 (B02 ②) --------------------------------------------
 *
 * Orca의 마크업 편집기, 실측 그대로(unsaved-close-queue-Cm9a2nZJ.js): 색 일곱,
 * 굵기 셋, 글자 다섯 단, 도구 여섯(펜·형광펜·화살표·사각형·타원·텍스트),
 * 확정 레이어 + 진행 셰이프의 두 겹 캔버스, past/future의 undo 문서. 페이지
 * 사각형은 네이티브 판의 것이므로 편집기는 판을 눕히고 그 자리에 선다 —
 * 캡처(browser_snapshot)가 먼저, 그 다음 판이 눕는다. */
const MARKUP_COLORS = ["#ef4444", "#f97316", "#eab308", "#22c55e", "#3b82f6", "#111827", "#ffffff"];
const MARKUP_COLOR_NAMES = {
  "#ef4444": "Red (#ef4444)",
  "#f97316": "Orange (#f97316)",
  "#eab308": "Yellow (#eab308)",
  "#22c55e": "Green (#22c55e)",
  "#3b82f6": "Blue (#3b82f6)",
  "#111827": "Black (#111827)",
  "#ffffff": "White (#ffffff)",
};
const MARKUP_WIDTHS = [2, 4, 8];
const MARKUP_FONT_SIZES = [14, 18, 24, 32, 48];
const MARKUP_DOWNSCALE_STEPS = [1, 0.85, 0.7, 0.55, 0.4, 0.3];
const MARKUP_HIGHLIGHT_ALPHA = 0.35;
const MARKUP_ARROW_HEAD_ANGLE = 0.45;
const MARKUP_TEXT_FONT =
  'ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif';

function markupUiFont() {
  const custom =
    typeof getComputedStyle === "function" && document?.documentElement
      ? getComputedStyle(document.documentElement).getPropertyValue("--font-ui").trim()
      : "";
  return custom || MARKUP_TEXT_FONT;
}
/* 클립보드 한도(clipboard-image-ddN0rPTV.js): base64 24MiB자 → 원본 18MiB,
 * 그리고 32Mi 픽셀. */
const MARKUP_MAX_SOURCE_BYTES = Math.floor(((24 * 1024 * 1024) / 4) * 3);
const MARKUP_MAX_PIXELS = 32 * 1024 * 1024;

function markupNormalizeRect(from, to) {
  return {
    x: Math.min(from.x, to.x),
    y: Math.min(from.y, to.y),
    width: Math.abs(to.x - from.x),
    height: Math.abs(to.y - from.y),
  };
}

function markupHaloColor(color) {
  return color.toLowerCase() === "#ffffff" ? "rgba(0,0,0,0.65)" : "rgba(255,255,255,0.85)";
}

function markupStrokePolyline(ctx, points, width) {
  if (points.length === 0) return;
  if (points.length === 1) {
    const point = points[0];
    ctx.beginPath();
    ctx.arc(point.x, point.y, Math.max(width / 2, 1), 0, Math.PI * 2);
    ctx.fill();
    return;
  }
  ctx.beginPath();
  ctx.moveTo(points[0].x, points[0].y);
  for (let i = 1; i < points.length; i += 1) ctx.lineTo(points[i].x, points[i].y);
  ctx.stroke();
}

function markupArrowHead(from, to, width) {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  if (dx === 0 && dy === 0) return null;
  const angle = Math.atan2(dy, dx);
  const size = Math.max(10, width * 3.5);
  const leftAngle = angle + Math.PI - MARKUP_ARROW_HEAD_ANGLE;
  const rightAngle = angle + Math.PI + MARKUP_ARROW_HEAD_ANGLE;
  return {
    left: { x: to.x + size * Math.cos(leftAngle), y: to.y + size * Math.sin(leftAngle) },
    right: { x: to.x + size * Math.cos(rightAngle), y: to.y + size * Math.sin(rightAngle) },
  };
}

function markupDrawShape(ctx, shape) {
  ctx.save();
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.strokeStyle = shape.color;
  ctx.fillStyle = shape.color;
  if (shape.kind === "pen") {
    ctx.lineWidth = shape.width;
    markupStrokePolyline(ctx, shape.points, shape.width);
  } else if (shape.kind === "highlight") {
    ctx.globalAlpha = MARKUP_HIGHLIGHT_ALPHA;
    const width = shape.width * 4;
    ctx.lineWidth = width;
    markupStrokePolyline(ctx, shape.points, width);
  } else if (shape.kind === "arrow") {
    ctx.lineWidth = shape.width;
    ctx.beginPath();
    ctx.moveTo(shape.from.x, shape.from.y);
    ctx.lineTo(shape.to.x, shape.to.y);
    ctx.stroke();
    const head = markupArrowHead(shape.from, shape.to, shape.width);
    if (head) {
      ctx.beginPath();
      ctx.moveTo(head.left.x, head.left.y);
      ctx.lineTo(shape.to.x, shape.to.y);
      ctx.lineTo(head.right.x, head.right.y);
      ctx.stroke();
    }
  } else if (shape.kind === "rect") {
    ctx.lineWidth = shape.width;
    const rect = markupNormalizeRect(shape.from, shape.to);
    ctx.strokeRect(rect.x, rect.y, rect.width, rect.height);
  } else if (shape.kind === "ellipse") {
    ctx.lineWidth = shape.width;
    const rect = markupNormalizeRect(shape.from, shape.to);
    ctx.beginPath();
    ctx.ellipse(
      rect.x + rect.width / 2,
      rect.y + rect.height / 2,
      rect.width / 2,
      rect.height / 2,
      0,
      0,
      Math.PI * 2,
    );
    ctx.stroke();
  } else if (shape.kind === "text") {
    ctx.font = `600 ${shape.fontSize}px ${markupUiFont()}`;
    ctx.textBaseline = "top";
    ctx.lineWidth = Math.max(shape.fontSize / 6, 2);
    ctx.strokeStyle = markupHaloColor(shape.color);
    ctx.strokeText(shape.text, shape.at.x, shape.at.y);
    ctx.fillText(shape.text, shape.at.x, shape.at.y);
  }
  ctx.restore();
}

function markupScaleShape(shape, scale) {
  const point = (one) => ({ x: one.x * scale, y: one.y * scale });
  if (shape.kind === "pen" || shape.kind === "highlight") {
    return { ...shape, width: shape.width * scale, points: shape.points.map(point) };
  }
  if (shape.kind === "text") {
    return { ...shape, fontSize: shape.fontSize * scale, at: point(shape.at) };
  }
  return { ...shape, width: shape.width * scale, from: point(shape.from), to: point(shape.to) };
}

/* Orca의 undo 문서: 셰이프 배열의 스냅숏이 past로, redo가 future로. */
function markupCommit(held, shape) {
  held.past.push(held.shapes.slice());
  held.future.length = 0;
  held.shapes.push(shape);
}

function markupSetShapes(held, shapes) {
  held.past.push(held.shapes.slice());
  held.future.length = 0;
  held.shapes = shapes;
}

function markupUndo(held) {
  const prev = held.past.pop();
  if (prev === undefined) return;
  held.future.unshift(held.shapes);
  held.shapes = prev;
}

function markupRedo(held) {
  const next = held.future.shift();
  if (next === undefined) return;
  held.past.push(held.shapes);
  held.shapes = next;
}

/* 캡처 → 편집기. 실패는 토스트로 말하고 아무것도 남기지 않는다(실측 문장). */
async function startBrowserMarkup(tab) {
  if (tab.marking || !browserWorkspaceCanControl(tab) || (tab.agentWorkspace && tab.workspace?.snapshotSupported !== true)) return;
  const revision = tab.workspace?.revision;
  const host = groupOf(tab.pane)?.browserView;
  const body = host?.querySelector(".browser-body");
  const rect = body?.getBoundingClientRect();
  if (!rect || rect.width <= 0 || rect.height <= 0) {
    toast(t("browser.markup.unavailable", "이 페이지에서는 스크린샷 마크업을 사용할 수 없습니다"), "halt");
    return;
  }
  let base;
  try {
    base = await invoke("browser_snapshot", { label: tab.label });
  } catch {
    toast(t("browser.markup.captureFailed", "그릴 페이지를 캡처하지 못했습니다"), "halt");
    return;
  }
  if (!browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab) || tab.workspace?.revision !== revision) return;
  tab.marking = {
    base,
    cssWidth: rect.width,
    cssHeight: rect.height,
    outputScale: window.devicePixelRatio || 1,
    shapes: [],
    past: [],
    future: [],
    inProgress: null,
    tool: "pen",
    color: MARKUP_COLORS[0],
    width: 4,
    fontSize: 18,
    pendingText: null,
    busy: false,
    node: null,
  };
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
}

function closeBrowserMarkup(tab) {
  if (!tab.marking) return;
  tab.marking = null;
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
}

/* 확정 레이어에 shapes를, 화면 캔버스에 확정+진행을 — 실측 renderCommittedLayer
 * / blitMarkupScene의 결. DPR은 [1,4]로 클램프(clampMarkupScale). */
function markupRepaint(held) {
  const canvas = held.node?.querySelector(".browser-markup-canvas");
  if (!canvas) return;
  const scale = Math.min(Math.max(window.devicePixelRatio || 1, 1), 4);
  const width = Math.max(1, Math.round(held.cssWidth * scale));
  const height = Math.max(1, Math.round(held.cssHeight * scale));
  if (held.layer.width !== width || held.layer.height !== height) {
    held.layer.width = width;
    held.layer.height = height;
    held.layerDirty = true;
  }
  if (held.layerDirty) {
    const layerCtx = held.layer.getContext("2d");
    layerCtx.setTransform(scale, 0, 0, scale, 0, 0);
    layerCtx.clearRect(0, 0, held.cssWidth, held.cssHeight);
    for (const shape of held.shapes) markupDrawShape(layerCtx, shape);
    held.layerDirty = false;
  }
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  const ctx = canvas.getContext("2d");
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, width, height);
  if (held.layer.width > 0) ctx.drawImage(held.layer, 0, 0, width, height);
  ctx.setTransform(scale, 0, 0, scale, 0, 0);
  if (held.inProgress) markupDrawShape(ctx, held.inProgress);
  const undo = held.node.querySelector(".browser-markup-undo");
  const redo = held.node.querySelector(".browser-markup-redo");
  const wipe = held.node.querySelector(".browser-markup-clear");
  undo.disabled = held.past.length === 0;
  redo.disabled = held.future.length === 0;
  wipe.disabled = held.past.length === 0 && held.future.length === 0;
  const dot = held.node.querySelector(".browser-markup-dot");
  dot.style.backgroundColor = held.color;
  const sizeSaid = held.node.querySelector(".browser-markup-fontsize-said");
  sizeSaid.textContent = String(held.fontSize);
  for (const one of held.node.querySelectorAll(".browser-markup-tool")) {
    one.setAttribute("aria-pressed", one.dataset.tool === held.tool ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-swatch")) {
    one.setAttribute("aria-pressed", one.dataset.color === held.color ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-width")) {
    one.setAttribute("aria-pressed", Number(one.dataset.width) === held.width ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-size")) {
    one.setAttribute(
      "aria-pressed",
      Number(one.dataset.size) === held.fontSize ? "true" : "false",
    );
  }
}

/* 진행 중 텍스트: 캔버스 위 그 자리의 input — Enter가 확정, Escape가 물린다
 * (실측). 빈(공백뿐인) 글은 셰이프가 되지 않는다. */
function markupCommitPendingText(tab, value) {
  const held = tab.marking;
  if (!held?.pendingText) return;
  const at = { x: held.pendingText.x, y: held.pendingText.y };
  held.pendingText = null;
  held.node.querySelector(".browser-markup-text")?.remove();
  const trimmed = value.trim();
  if (trimmed.length > 0) {
    markupCommit(held, {
      kind: "text",
      color: held.color,
      at,
      text: trimmed,
      fontSize: held.fontSize,
    });
    held.layerDirty = true;
  }
  markupRepaint(held);
}

function markupPlacePendingText(tab, point) {
  const held = tab.marking;
  if (held.pendingText) return;
  held.pendingText = { x: point.x, y: point.y };
  const field = document.createElement("input");
  field.className = "browser-markup-text";
  field.type = "text";
  field.spellcheck = false;
  field.setAttribute("aria-label", t("browser.markup.textInput", "주석 텍스트"));
  field.style.left = `${point.x}px`;
  field.style.top = `${point.y}px`;
  field.style.fontSize = `${held.fontSize}px`;
  field.style.color = held.color;
  field.style.textShadow =
    held.color.toLowerCase() === "#ffffff"
      ? "0 0 3px rgba(0,0,0,0.7)"
      : "0 0 3px rgba(255,255,255,0.9), 0 0 2px rgba(255,255,255,0.9)";
  field.addEventListener("pointerdown", (event) => event.stopPropagation());
  field.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      markupCommitPendingText(tab, field.value);
    } else if (event.key === "Escape") {
      event.preventDefault();
      held.pendingText = null;
      field.remove();
    }
  });
  field.addEventListener("blur", () => {
    if (tab.marking?.pendingText) markupCommitPendingText(tab, field.value);
  });
  held.node.querySelector(".browser-markup-stage").appendChild(field);
  requestAnimationFrame(() => field.focus());
}

/* 팝오버는 제 단추의 오른쪽 끝에 매달린다. 좁은 판에서 막대가 접혀 단추가 줄 처음에 오면 그 자리는 판 밖이라,
 * 그때만 판(독) 안으로 옮긴다. 가장자리 여백은 폭 상한(100cqi - --space-5)의 한쪽 몫인 --space-3. */
function keepMarkupPopInPane(pop) {
  pop.style.translate = "";
  const pane = pop.closest(".browser-markup-dock")?.getBoundingClientRect();
  if (!pane) return;
  const box = pop.getBoundingClientRect();
  const edge = Number.parseFloat(getComputedStyle(pop).getPropertyValue("--space-3")) || 0;
  const shift = Math.max(pane.left + edge - box.left, Math.min(0, pane.right - edge - box.right));
  if (shift !== 0) pop.style.translate = `${shift}px 0`;
}

function buildMarkupEditor(tab) {
  const held = tab.marking;
  const root = document.createElement("div");
  root.className = "browser-markup-editor";
  held.node = root;
  held.layer = document.createElement("canvas");
  held.layerDirty = true;

  const stage = document.createElement("div");
  stage.className = "browser-markup-stage";
  const image = document.createElement("img");
  image.className = "browser-markup-img";
  image.alt = "";
  image.draggable = false;
  image.src = held.base;
  const canvas = document.createElement("canvas");
  canvas.className = "browser-markup-canvas";
  stage.append(image, canvas);
  root.appendChild(stage);

  const pointAt = (event) => {
    const box = canvas.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  };
  canvas.addEventListener("pointerdown", (event) => {
    if (held.busy || event.button !== 0) return;
    const point = pointAt(event);
    if (held.tool === "text") {
      event.preventDefault();
      markupPlacePendingText(tab, point);
      return;
    }
    canvas.setPointerCapture(event.pointerId);
    held.inProgress =
      held.tool === "pen" || held.tool === "highlight"
        ? { kind: held.tool, color: held.color, width: held.width, points: [point] }
        : { kind: held.tool, color: held.color, width: held.width, from: point, to: point };
    markupRepaint(held);
  });
  canvas.addEventListener("pointermove", (event) => {
    const going = held.inProgress;
    if (!going) return;
    const point = pointAt(event);
    if (going.kind === "pen" || going.kind === "highlight") going.points.push(point);
    else going.to = point;
    markupRepaint(held);
  });
  const settle = () => {
    if (!held.inProgress) return;
    markupCommit(held, held.inProgress);
    held.inProgress = null;
    held.layerDirty = true;
    markupRepaint(held);
  };
  canvas.addEventListener("pointerup", settle);
  canvas.addEventListener("pointercancel", settle);

  // ---- 아래 가운데의 두 줄: 도구 막대, 그리고 확인 줄(실측 배치) ----
  const dock = document.createElement("div");
  dock.className = "browser-markup-dock";
  const bar = document.createElement("div");
  bar.className = "browser-markup-bar";
  const tools = [
    ["pen", "pencil", t("browser.markup.pen", "펜")],
    ["highlight", "highlighter", t("browser.markup.highlight", "형광펜")],
    ["arrow", "arrow-up-right", t("browser.markup.arrow", "화살표")],
    ["rect", "square", t("browser.markup.rect", "사각형")],
    ["ellipse", "circle", t("browser.markup.ellipse", "타원")],
    ["text", "type", t("browser.markup.text", "텍스트")],
  ];
  for (const [kind, glyph, label] of tools) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-tool";
    one.dataset.tool = kind;
    one.dataset.tip = label;
    one.setAttribute("aria-label", label);
    one.innerHTML = icon(glyph);
    one.addEventListener("click", () => {
      held.tool = kind;
      markupRepaint(held);
    });
    bar.appendChild(one);
  }
  const sep = () => {
    const line = document.createElement("span");
    line.className = "browser-markup-sep";
    return line;
  };
  bar.appendChild(sep());
  // 색·두께 팝오버(실측: 스와치 일곱 + 두께 셋)와 글자 크기 팝오버(다섯 단).
  const styleWrap = document.createElement("span");
  styleWrap.className = "browser-markup-pop-wrap";
  const styleDoor = document.createElement("button");
  styleDoor.type = "button";
  styleDoor.className = "browser-markup-tool browser-markup-style";
  styleDoor.dataset.tip = t("browser.markup.style", "색상 및 두께");
  styleDoor.setAttribute("aria-label", t("browser.markup.style", "색상 및 두께"));
  styleDoor.innerHTML = '<span class="browser-markup-dot"></span>';
  const stylePop = document.createElement("div");
  stylePop.className = "browser-markup-pop";
  stylePop.hidden = true;
  const swatches = document.createElement("div");
  swatches.className = "browser-markup-swatches";
  for (const color of MARKUP_COLORS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-swatch";
    one.dataset.color = color;
    one.setAttribute("aria-label", MARKUP_COLOR_NAMES[color] ?? color);
    one.style.backgroundColor = color;
    one.addEventListener("click", () => {
      held.color = color;
      markupRepaint(held);
    });
    swatches.appendChild(one);
  }
  const widths = document.createElement("div");
  widths.className = "browser-markup-widths";
  for (const width of MARKUP_WIDTHS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-width";
    one.dataset.width = String(width);
    one.setAttribute("aria-label", t("browser.markup.widthOption", "{{n}} px", { n: width }));
    one.innerHTML = `<span style="width:${width + 2}px;height:${width + 2}px"></span>`;
    one.addEventListener("click", () => {
      held.width = width;
      markupRepaint(held);
    });
    widths.appendChild(one);
  }
  stylePop.append(swatches, widths);
  styleDoor.addEventListener("click", () => {
    stylePop.hidden = !stylePop.hidden;
    sizePop.hidden = true;
  });
  styleWrap.append(styleDoor, stylePop);
  bar.appendChild(styleWrap);
  // 글자 크기는 막대의 오른쪽에 서므로 팝오버를 제 단추의 오른쪽 끝에 매단다 — 뒤에 구분선이 와서 마지막 span 규칙은 닿지 않는다.
  const sizeWrap = document.createElement("span");
  sizeWrap.className = "browser-markup-pop-wrap browser-markup-pop-end";
  const sizeDoor = document.createElement("button");
  sizeDoor.type = "button";
  sizeDoor.className = "browser-markup-tool browser-markup-fontsize";
  sizeDoor.dataset.tip = t("browser.markup.fontSize", "글자 크기");
  sizeDoor.setAttribute("aria-label", t("browser.markup.fontSize", "글자 크기"));
  sizeDoor.innerHTML = `${icon("type")}<span class="browser-markup-fontsize-said"></span>`;
  const sizePop = document.createElement("div");
  sizePop.className = "browser-markup-pop";
  sizePop.hidden = true;
  const sizes = document.createElement("div");
  sizes.className = "browser-markup-sizes";
  for (const size of MARKUP_FONT_SIZES) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-size";
    one.dataset.size = String(size);
    one.setAttribute("aria-label", t("browser.markup.widthOption", "{{n}} px", { n: size }));
    one.textContent = String(size);
    one.addEventListener("click", () => {
      held.fontSize = size;
      markupRepaint(held);
    });
    sizes.appendChild(one);
  }
  sizePop.appendChild(sizes);
  sizeDoor.addEventListener("click", () => {
    sizePop.hidden = !sizePop.hidden;
    stylePop.hidden = true;
    if (!sizePop.hidden) keepMarkupPopInPane(sizePop);
  });
  sizeWrap.append(sizeDoor, sizePop);
  bar.appendChild(sizeWrap);
  bar.appendChild(sep());
  const undo = document.createElement("button");
  undo.type = "button";
  undo.className = "browser-markup-tool browser-markup-undo";
  undo.dataset.tip = t("browser.markup.undo", "실행 취소");
  undo.setAttribute("aria-label", t("browser.markup.undo", "실행 취소"));
  undo.innerHTML = icon("undo-2");
  undo.addEventListener("click", () => {
    markupUndo(held);
    held.layerDirty = true;
    markupRepaint(held);
  });
  const redo = document.createElement("button");
  redo.type = "button";
  redo.className = "browser-markup-tool browser-markup-redo";
  redo.dataset.tip = t("browser.markup.redo", "다시 실행");
  redo.setAttribute("aria-label", t("browser.markup.redo", "다시 실행"));
  redo.innerHTML = icon("redo-2");
  redo.addEventListener("click", () => {
    markupRedo(held);
    held.layerDirty = true;
    markupRepaint(held);
  });
  const wipe = document.createElement("button");
  wipe.type = "button";
  wipe.className = "browser-markup-tool browser-markup-clear";
  wipe.dataset.tip = t("browser.markup.clear", "모두 지우기");
  wipe.setAttribute("aria-label", t("browser.markup.clear", "모두 지우기"));
  wipe.innerHTML = icon("trash");
  wipe.addEventListener("click", () => {
    held.pendingText = null;
    held.node.querySelector(".browser-markup-text")?.remove();
    held.inProgress = null;
    if (held.shapes.length > 0) markupSetShapes(held, []);
    held.layerDirty = true;
    markupRepaint(held);
  });
  bar.append(undo, redo, wipe);
  dock.appendChild(bar);

  const confirm = document.createElement("div");
  confirm.className = "browser-markup-confirm";
  const hint = document.createElement("span");
  hint.className = "browser-markup-hint";
  hint.textContent = t(
    "browser.markup.hint",
    "페이지에 그린 다음 마크업을 복사해 에이전트에 붙여넣으세요.",
  );
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "browser-markup-act";
  cancel.innerHTML = `${icon("x")}<span>${t("browser.markup.cancel", "취소")}</span>`;
  cancel.addEventListener("click", () => closeBrowserMarkup(tab));
  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "browser-markup-act browser-markup-copy";
  copy.innerHTML = `${icon("check")}<span>${t("browser.markup.copy", "마크업 복사")}</span>`;
  copy.addEventListener("click", () => void copyBrowserMarkup(tab));
  confirm.append(hint, cancel, copy);
  dock.appendChild(confirm);
  root.appendChild(dock);

  markupRepaint(held);
  return root;
}

/* 합성과 배달(실측 composeMarkupDataUrl): 바탕을 cssW×scale로 눕히고 셰이프를
 * 같은 자로 얹은 뒤, 한도(원본 18MiB·32Mi픽셀)에 들 때까지 사다리를 내려간다.
 * 클립보드에는 픽셀(RGBA)로 — PNG 인코딩은 한도 셈에만 쓴다. */
function markupDataUrlBytes(dataUrl) {
  const comma = dataUrl.indexOf(",");
  if (comma === -1) return 0;
  const payload = dataUrl.slice(comma + 1);
  const padding = payload.endsWith("==") ? 2 : payload.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((payload.length * 3) / 4) - padding);
}

/* 한도 셈에 쓰는 PNG 크기 — blob이 제 크기를 이미 아니 data URL을 왕복할
 * 이유가 없다(Orca는 dataUrl 길이로 셌다 — 값은 같고 길은 짧다). */
function markupPngBytes(canvas) {
  return new Promise((resolve) => {
    if (typeof canvas.toBlob === "function") {
      canvas.toBlob((blob) => {
        if (blob) resolve(blob.size);
        else resolve(markupDataUrlBytes(canvas.toDataURL("image/png")));
      }, "image/png");
      return;
    }
    resolve(markupDataUrlBytes(canvas.toDataURL("image/png")));
  });
}

function markupBase64(bytes) {
  let out = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    out += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
  }
  return btoa(out);
}

async function copyBrowserMarkup(tab) {
  const held = tab.marking;
  if (!held || held.busy) return;
  const image = held.node?.querySelector(".browser-markup-img");
  if (!image || !image.complete) return;
  held.busy = true;
  held.node.querySelector(".browser-markup-copy").disabled = true;
  try {
    const area = held.cssWidth * held.cssHeight;
    const wanted = Math.min(Math.max(held.outputScale, 1), 4);
    const scale = area > 0 ? Math.min(wanted, Math.sqrt(MARKUP_MAX_PIXELS / area)) : wanted;
    const composite = document.createElement("canvas");
    composite.width = Math.max(1, Math.floor(held.cssWidth * scale));
    composite.height = Math.max(1, Math.floor(held.cssHeight * scale));
    const ctx = composite.getContext("2d");
    ctx.drawImage(image, 0, 0, composite.width, composite.height);
    for (const shape of held.shapes) markupDrawShape(ctx, markupScaleShape(shape, scale));
    let chosen = null;
    for (const step of MARKUP_DOWNSCALE_STEPS) {
      let canvas = composite;
      if (step < 1) {
        canvas = document.createElement("canvas");
        canvas.width = Math.max(1, Math.round(composite.width * step));
        canvas.height = Math.max(1, Math.round(composite.height * step));
        canvas.getContext("2d").drawImage(composite, 0, 0, canvas.width, canvas.height);
      }
      const bytes = await markupPngBytes(canvas);
      chosen = canvas;
      if (bytes <= MARKUP_MAX_SOURCE_BYTES) break;
    }
    const pixels = chosen
      .getContext("2d")
      .getImageData(0, 0, chosen.width, chosen.height);
    await invoke("set_clipboard_image", {
      rgba: markupBase64(new Uint8Array(pixels.data.buffer)),
      width: chosen.width,
      height: chosen.height,
    });
    toast(
      t("browser.markup.copied", "마크업을 복사했습니다 — 에이전트에 붙여넣으세요 ({{keys}})", {
        keys: chordLabel("mod+v"),
      }),
    );
    closeBrowserMarkup(tab);
  } catch (error) {
    toast(t("browser.markup.attachFailed", "마크업 스크린샷을 첨부하지 못했습니다"), "halt");
    held.busy = false;
    const door = held.node?.querySelector(".browser-markup-copy");
    if (door) door.disabled = false;
  }
}

