/* ---- 주변 탐색의 읽기 보기 (t-192533) ----
 *
 * 깊이 1의 주변 탐색은 「이 페이지로 들어오는 것 · 이 페이지 · 나가는 것」을 읽는 일이다. 그림의 고리는 그 방향을 선의
 * 굵기와 작은 화살촉으로만 말하므로, 판이 넓고 직접 연결이 몇 안 되면 같은 모델을 세 열의 이름 카드로 읽게 한다 —
 * 가운데에 고른 페이지, 왼쪽에 들어오는 연결, 오른쪽에 나가는 연결, 선은 출발에서 도착으로 화살촉이 도착 카드를
 * 가리킨다. 둘째 단계의 이웃과 이웃끼리의 선은 직접 연결이 아니므로 카드가 아니라 아래 띠에 글로 선다.
 *
 * 이것은 두 번째 그래프 엔진이 아니라 **보여 주는 층**이다: 고리의 좌표·점·선·카메라·이력은 그대로 그 밑에서 서고
 * (`knowledgeRingArrange`), 이 층은 그려진 점·선(`layout.drawn`·`drawnEdge`)과 모델의 방향(`model.from`)·종류·근거를
 * 읽을 뿐이다. 서지 않는 판 — 깊이 2 이상, 찾기·경로·자르개·군집·코드·공급망, 좁은 판, 카드가 판을 넘치는 판 — 과
 * 사람이 「고리로 보기」를 고른 판은 지금의 고리 그대로다. */
/* 선·화살촉의 종류별 잉크 — 토큰 이름만 든다(`mentions`는 CSS의 기본 잉크). */
const KNOWLEDGE_READING_INK = Object.freeze({
  related: "--knowledge-typed-related", implements: "--knowledge-typed-implements", depends_on: "--knowledge-typed-depends-on",
  supersedes: "--knowledge-typed-supersedes", contradicts: "--knowledge-typed-contradicts", merge: "--knowledge-merge-ink",
  affects: "--knowledge-typed-affects",
});
const KNOWLEDGE_READING = Object.freeze({ minWide: 640, minTall: 320, wireGap: 8, headTip: 7, headHalf: 4, cardPitch: 40 });

/* 한 중심의 직접 연결을 모델에서 읽는다: 들어오는·나가는 줄과 이웃끼리의 줄. 그려지지 않은 점·선은 없는 것이다. */
function knowledgeReadingRows(layout, seat) {
  const model = layout.model;
  const { start, neighbour, throughEdge, from, to, kind, provenance, keys } = model;
  const { drawn, drawnEdge } = layout;
  const incoming = [];
  const outgoing = [];
  const near = new Set();
  for (let at = start[seat]; at < start[seat + 1]; at += 1) {
    const edge = throughEdge[at];
    const other = neighbour[at];
    if (other === seat || drawn[other] !== 1 || drawnEdge[edge] !== 1) continue;
    near.add(other);
    (from[edge] === seat ? outgoing : incoming).push({ other, edge, kind: kind[edge], provenance: provenance[edge] });
  }
  const order = (left, right) => left.kind - right.kind
    || (keys[left.other] < keys[right.other] ? -1 : keys[left.other] > keys[right.other] ? 1 : 0);
  incoming.sort(order);
  outgoing.sort(order);
  const across = [];
  for (const here of near) {
    for (let at = start[here]; at < start[here + 1]; at += 1) {
      const edge = throughEdge[at];
      const other = neighbour[at];
      if (from[edge] !== here || other === here || other === seat || !near.has(other) || drawnEdge[edge] !== 1) continue;
      across.push({ from: here, to: to[edge], edge, kind: kind[edge], provenance: provenance[edge] });
    }
  }
  across.sort((left, right) => left.edge - right.edge);
  return { incoming, outgoing, across };
}

/* 읽기 보기를 세울 수 있는 판인가 — 판의 상태만 읽는다(크기는 부르는 쪽이 잰다). */
function knowledgeReadingState(view, layout) {
  if (knowledgeMode !== "local" || knowledgeFocusDepth !== 1 || knowledgeSelectedKey === null) return -1;
  if (layout.ring === null || layout.drawn === null || layout.model.supplyFolded !== null) return -1;
  if (knowledgeQuery.trim() !== "" || knowledgePath !== null || knowledgeSlicerCutoff > 0
    || knowledgeClusterPicked >= 0 || knowledgeShowCode) return -1;
  if (typeof knowledgeUniverseCovers === "function" && knowledgeUniverseCovers(view)) return -1;
  const seat = layout.model.keys.indexOf(knowledgeSelectedKey);
  return seat >= 0 && layout.ring.seat === seat ? seat : -1;
}

/* 읽기 보기를 세울 판의 자리: 상태·넓이에 더해, 직접 연결 수가 두 열이 담을 수 있는 카드의 상한(캔버스 높이 ÷ 카드 한 장의 최소
 * 높이의 두 배)을 넘으면 카드를 짓거나 줄을 훑기 전에 물러선다 — 허브 하나가 수백 장의 카드를 만들지 않는다. */
function knowledgeReadingSeat(view, layout, canvas) {
  if (canvas.clientWidth < KNOWLEDGE_READING.minWide || canvas.clientHeight < KNOWLEDGE_READING.minTall) return -1;
  const seat = knowledgeReadingState(view, layout);
  if (seat < 0) return -1;
  const { start } = layout.model;
  return start[seat + 1] - start[seat] > 2 * Math.floor(canvas.clientHeight / KNOWLEDGE_READING.cardPitch) ? -1 : seat;
}

function buildKnowledgeReading() {
  const layer = document.createElement("div");
  layer.className = "knowledge-reading";
  layer.hidden = true;
  layer.setAttribute("role", "group");
  layer.dataset.i18nAria = "knowledge.readingLabel";
  layer.setAttribute("aria-label", t("knowledge.readingLabel", "주변 연결 읽기"));
  const wires = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  wires.setAttribute("class", "knowledge-reading-wires");
  wires.setAttribute("aria-hidden", "true");
  const cols = document.createElement("div");
  cols.className = "knowledge-reading-cols";
  for (const side of ["in", "centre", "out"]) {
    const col = document.createElement("section");
    col.className = `knowledge-reading-col is-${side}`;
    const head = document.createElement("h4");
    head.className = "knowledge-reading-head";
    const list = document.createElement("ul");
    list.className = "knowledge-reading-list";
    col.append(head, list);
    cols.appendChild(col);
  }
  const foot = document.createElement("div");
  foot.className = "knowledge-reading-foot";
  const key = document.createElement("span");
  key.className = "knowledge-reading-key";
  const across = document.createElement("ul");
  across.className = "knowledge-reading-across";
  foot.append(key, across);
  layer.append(wires, cols, foot);
  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "btn knowledge-reading-toggle";
  toggle.dataset.keyboardOwner = "true";
  toggle.hidden = true;
  return { layer, toggle };
}

function knowledgeReadingRelation(row) {
  const road = knowledgeProvenanceWord(row.provenance);
  return road === "" ? knowledgeEdgeWord(row.kind) : `${knowledgeEdgeWord(row.kind)} · ${road}`;
}

function knowledgeReadingMark(row) {
  const mark = document.createElement("span");
  mark.className = `knowledge-legend-edge kind-${KNOWLEDGE_EDGE_KINDS[row.kind]}`;
  mark.setAttribute("aria-hidden", "true");
  return mark;
}

/* 고른 페이지의 직접 연결을 세 열로 그린다. 서지 못하면(넘침·좁음·상태) 층을 거두고 고리가 그대로 보인다. */
function knowledgeReadingPaint(view, layout) {
  const stage = view.querySelector(".knowledge-stage");
  const canvas = view.querySelector(".knowledge-canvas");
  if (stage === null || canvas === null) return;
  const seat = knowledgeReadingSeat(view, layout, canvas);
  let layer = stage.querySelector(".knowledge-reading");
  let toggle = stage.querySelector(".knowledge-reading-toggle");
  /* 설 수 없는 판은 층의 몸을 짓지도 않는다. */
  if (layer === null && seat < 0) return;
  if (layer === null) {
    const built = buildKnowledgeReading();
    layer = built.layer;
    toggle = built.toggle;
    stage.append(layer, toggle);
    /* Esc는 판의 Esc 하나다 — 층과 토글은 캔버스의 바깥이라 그 처리기가 못 듣는다. 그리로 넘길 뿐, 새 사다리를 세우지 않는다. */
    const handOnEscape = (event) => {
      if (event.key === "Escape") canvas.onkeydown?.(event);
    };
    layer.onkeydown = handOnEscape;
    toggle.onkeydown = handOnEscape;
    layer.onclick = (event) => {
      const card = event.target.closest("[data-knowledge-key]");
      if (card === null) return;
      setKnowledgeSuggesting(view, false);
      selectKnowledgeNode(view, card.dataset.knowledgeKey);
    };
    toggle.onclick = (event) => {
      setKnowledgeSuggesting(view, false);
      /* 포인터로 누른 토글은 초점을 쥐지 않는다 — 단추는 글자를 삼키는 자리라, 다음 글자가 키 싱크로 가게 놓는다(키보드 누름은 그대로). */
      if (event.detail > 0) toggle.blur();
      view.dataset.knowledgeReading = view.dataset.knowledgeReading === "ring" ? "cards" : "ring";
      const held = knowledgeLayouts.get(view);
      if (held) knowledgeReadingPaint(view, held);
    };
  }
  const retire = () => {
    layer.hidden = true;
    toggle.hidden = true;
    canvas.classList.remove("is-reading");
    canvas.inert = false;
    stage.classList.remove("is-reading");
    delete layer.dataset.knowledgeStamp;
    delete layer.dataset.knowledgeWired;
    /* 물러난 층은 옛 중심의 카드와 선을 쥐고 있지 않는다. */
    layer.querySelectorAll(".knowledge-reading-list, .knowledge-reading-wires").forEach((node) => node.replaceChildren());
  };
  if (seat < 0) {
    /* 「고리로 보기」는 사람의 고름이다 — 찾기·깊이·보기가 잠시 층을 거두어도 지우지 않는다. */
    retire();
    return;
  }
  const model = layout.model;
  const rows = knowledgeReadingRows(layout, seat);
  if (rows.incoming.length + rows.outgoing.length === 0) {
    retire();
    return;
  }
  const lists = layer.querySelectorAll(".knowledge-reading-list");
  const heads = layer.querySelectorAll(".knowledge-reading-head");
  const key = model.keys[seat];
  const stamp = `${model.signature}|${key}|${layout.drawnStamp}|${canvas.clientWidth}x${canvas.clientHeight}|${t("knowledge.readingLabel", "")}`;
  const arrived = layer.dataset.knowledgeKey !== key;
  if (layer.dataset.knowledgeStamp !== stamp) {
    const card = (row, side) => {
      const item = document.createElement("li");
      item.className = "knowledge-reading-item";
      const press = document.createElement("button");
      press.type = "button";
      press.dataset.keyboardOwner = "true";
      press.className = "knowledge-reading-card";
      press.dataset.knowledgeKey = model.keys[row.other];
      press.dataset.knowledgeEdge = String(row.edge);
      press.dataset.edgeKind = KNOWLEDGE_EDGE_KINDS[row.kind];
      press.dataset.edgeProvenance = KNOWLEDGE_EDGE_PROVENANCES[row.provenance]?.id ?? "";
      press.dataset.edgeDirection = side;
      press.setAttribute("aria-label", t(side === "in" ? "knowledge.readingCardIn" : "knowledge.readingCardOut",
        side === "in" ? "«{{name}}» → 이 페이지 · {{relation}}" : "이 페이지 → «{{name}}» · {{relation}}",
        { name: model.titles[row.other], relation: knowledgeReadingRelation(row) }));
      const name = document.createElement("span");
      name.className = "knowledge-reading-name";
      name.textContent = model.titles[row.other];
      const note = document.createElement("span");
      note.className = "knowledge-reading-note";
      const word = document.createElement("span");
      word.textContent = knowledgeReadingRelation(row);
      note.append(knowledgeReadingMark(row), word);
      press.append(name, note);
      item.appendChild(press);
      return item;
    };
    const focused = layer.contains(document.activeElement);
    heads[0].textContent = t("knowledge.readingIn", "들어오는 {{count}}", { count: rows.incoming.length });
    heads[1].textContent = t("knowledge.readingSelected", "선택");
    heads[2].textContent = t("knowledge.readingOut", "나가는 {{count}}", { count: rows.outgoing.length });
    lists[0].replaceChildren(...rows.incoming.map((row) => card(row, "in")));
    lists[2].replaceChildren(...rows.outgoing.map((row) => card(row, "out")));
    const rank = layout.community[seat];
    const centre = document.createElement("li");
    centre.className = "knowledge-reading-item knowledge-reading-centre";
    centre.dataset.centreKey = key;
    /* 가운데는 단추가 아니다 — 글자는 키 싱크로 가고(`data-keyboard-owner`가 없다), Tab만 이 자리의 것이다. */
    centre.dataset.treeKeys = "Tab";
    const title = document.createElement("span");
    title.className = "knowledge-reading-name";
    title.textContent = model.titles[seat];
    const path = document.createElement("span");
    path.className = "knowledge-reading-path";
    path.textContent = key;
    const meta = document.createElement("span");
    meta.className = "knowledge-reading-note";
    meta.textContent = rank < layout.namedCount
      ? t("knowledge.readingSelectedIn", "선택됨 · {{cluster}}", { cluster: knowledgeClusterWord(layout, rank) })
      : t("knowledge.readingSelectedOnly", "선택됨");
    centre.append(title, path, meta);
    lists[1].replaceChildren(centre);
    /* 카드를 눌러 중심이 옮을 때 초점이 사라지지 않게 — 눌린 카드는 새 중심이 되었으므로 그 자리가 초점을 받는다. */
    if (focused) {
      centre.tabIndex = -1;
      centre.focus({ preventScroll: true });
    }
    const foot = layer.querySelector(".knowledge-reading-foot");
    layer.querySelector(".knowledge-reading-key").textContent = t("knowledge.readingArrowKey", "화살표 = 출발 → 도착");
    const across = layer.querySelector(".knowledge-reading-across");
    across.hidden = rows.across.length === 0;
    across.replaceChildren(...rows.across.map((row) => {
      const item = document.createElement("li");
      item.className = "knowledge-reading-cross";
      item.dataset.edgeKind = KNOWLEDGE_EDGE_KINDS[row.kind];
      item.dataset.edgeProvenance = KNOWLEDGE_EDGE_PROVENANCES[row.provenance]?.id ?? "";
      item.textContent = t("knowledge.readingCross", "이웃끼리 «{{from}}» → «{{to}}» · {{relation}}",
        { from: model.titles[row.from], to: model.titles[row.to], relation: knowledgeReadingRelation(row) });
      return item;
    }));
    foot.dataset.across = String(rows.across.length);
    layer.dataset.knowledgeStamp = stamp;
  }
  const optedOut = view.dataset.knowledgeReading === "ring";
  /* 재어 본다: 층을 세워 열마다 넘치는지 묻고, 넘치면 고리가 그대로 보인다(카드를 줄이거나 자르지 않는다). */
  layer.hidden = false;
  stage.classList.add("is-reading");
  let fits = true;
  for (const list of lists) {
    /* 가운데로 모은 줄은 넘치면 위아래로 똑같이 번지므로 scrollHeight는 위쪽의 넘침을 못 본다 — 첫·끝 카드의 자리로 묻는다. */
    const room = list.getBoundingClientRect();
    const first = list.firstElementChild?.getBoundingClientRect();
    const last = list.lastElementChild?.getBoundingClientRect();
    if (first !== undefined && (first.top < room.top - 1 || last.bottom > room.bottom + 1)) fits = false;
  }
  const foot = layer.querySelector(".knowledge-reading-foot");
  if (foot.scrollHeight > foot.clientHeight + 1) fits = false;
  if (!fits) {
    retire();
    return;
  }
  toggle.hidden = false;
  toggle.textContent = optedOut ? t("knowledge.readingToCards", "카드로 읽기") : t("knowledge.readingToRing", "고리로 보기");
  toggle.setAttribute("aria-pressed", String(!optedOut));
  if (optedOut) {
    layer.hidden = true;
    canvas.classList.remove("is-reading");
    canvas.inert = false;
    stage.classList.remove("is-reading");
    return;
  }
  /* 고리는 가려 두되(층이 덮는다) 손도 초점도 받지 않는다 — 보이지 않는 점이 눌리거나 Tab에 잡히지 않게. */
  canvas.classList.add("is-reading");
  canvas.inert = true;
  /* 같은 판의 다시 그림은 선을 다시 긋지 않는다 — 카드의 자리가 바뀌는 때(그림·크기)는 도장이 바뀐다. */
  if (layer.dataset.knowledgeWired !== stamp) {
    knowledgeReadingWires(layer, rows);
    layer.dataset.knowledgeWired = stamp;
  }
  if (arrived) {
    layer.dataset.knowledgeKey = key;
    layer.classList.remove("is-arriving");
    void layer.offsetWidth;
    layer.classList.add("is-arriving");
  }
}

/* 선은 카드의 실제 자리에서 잰다: 들어오는 카드의 오른쪽 가장자리 → 가운데 카드의 왼쪽, 가운데 카드의 오른쪽 →
 * 나가는 카드의 왼쪽. 도착 쪽 끝에는 화살촉이 있다. 같은 쪽에 닿는 선은 가운데 카드의 변에 나란히 퍼진다. */
function knowledgeReadingWires(layer, rows) {
  const wires = layer.querySelector(".knowledge-reading-wires");
  const box = layer.getBoundingClientRect();
  wires.setAttribute("viewBox", `0 0 ${box.width} ${box.height}`);
  const centre = layer.querySelector(".knowledge-reading-centre").getBoundingClientRect();
  const spot = (rect) => ({ left: rect.left - box.left, right: rect.right - box.left, mid: rect.top + rect.height / 2 - box.top });
  const middle = { left: centre.left - box.left, right: centre.right - box.left, top: centre.top - box.top, height: centre.height };
  const parts = [];
  const draw = (cards, side) => {
    cards.forEach((card, index) => {
      const there = spot(card.getBoundingClientRect());
      const meet = middle.top + (middle.height * (index + 1)) / (cards.length + 1);
      const [x1, y1, x2, y2] = side === "in" ? [there.right, there.mid, middle.left, meet] : [middle.right, meet, there.left, there.mid];
      const bend = (x2 - x1) / 2;
      const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("class", `knowledge-reading-wire kind-${card.dataset.edgeKind} is-${card.dataset.edgeProvenance || "unknown"}`);
      path.setAttribute("d", `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2 - 1} ${y2}`);
      path.dataset.knowledgeEdge = card.dataset.knowledgeEdge;
      path.dataset.edgeDirection = side;
      const ink = KNOWLEDGE_READING_INK[card.dataset.edgeKind];
      if (ink !== undefined) path.style.color = `var(${ink})`;
      const tip = document.createElementNS("http://www.w3.org/2000/svg", "path");
      tip.setAttribute("class", `knowledge-reading-tip kind-${card.dataset.edgeKind} is-${card.dataset.edgeProvenance || "unknown"}`);
      tip.setAttribute("d", `M ${x2} ${y2} L ${x2 - KNOWLEDGE_READING.headTip} ${y2 - KNOWLEDGE_READING.headHalf} L ${x2 - KNOWLEDGE_READING.headTip} ${y2 + KNOWLEDGE_READING.headHalf} Z`);
      tip.dataset.knowledgeEdge = card.dataset.knowledgeEdge;
      tip.dataset.edgeDirection = side;
      if (ink !== undefined) tip.style.color = `var(${ink})`;
      parts.push(path, tip);
    });
  };
  draw([...layer.querySelectorAll(".knowledge-reading-col.is-in .knowledge-reading-card")], "in");
  draw([...layer.querySelectorAll(".knowledge-reading-col.is-out .knowledge-reading-card")], "out");
  wires.replaceChildren(...parts);
}
