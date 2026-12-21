/* Loaded only for a settled visual in an answer. Keep the actual code
 * frame/table: copying, wrapping and the reader's place belong to the
 * conversation. A preview is disposable; a failure must leave its source. */
const answerMedia = (() => {
  "use strict";
  const elOf = (tag, cls = "", text = "") => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text) node.textContent = text;
    return node;
  };
  const sheet = elOf("link");
  sheet.rel = "stylesheet";
  sheet.href = "./shell-answer-media.css";
  const ready = new Promise((resolve, reject) => {
    sheet.onload = () => resolve();
    sheet.onerror = reject;
    document.head.appendChild(sheet);
  });
  const scrim = el("answer-media-scrim");
  const dialog = scrim.firstElementChild;
  const maxBytes = 12 * 1024 * 1024;
  const sourceLimit = 64 * 1024;
  const words = {
    preview: () => t("media.preview", "미리보기"),
    source: () => t("media.source", "원문"),
    table: () => t("media.table", "표"),
    text: () => t("media.text", "텍스트"),
    save: (kind) => t("media.save", "{{kind}} 내려받기", { kind }),
    chart: () => t("media.chart", "차트"),
    invalid: () => t("media.invalid", "자료를 표시할 수 없습니다. 원문의 형식과 크기를 확인하세요."),
    locked: () => t("media.locked", "암호가 필요한 PDF입니다. 원본을 PDF 앱에서 열어 주세요."),
    unavailable: () => t("media.unavailable", "이 PDF를 열 수 없습니다. 파일을 직접 선택하거나 원본을 확인하세요."),
    failed: () => t("media.failed", "미리보기를 불러오지 못했습니다. 원문을 확인하거나 다시 시도하세요."),
    size: () => t("media.size", "12MB 이하의 PDF를 선택하세요."),
  };

  function control(icon, label, action, visible = false) {
    const b = elOf("button", "answer-tool");
    b.type = "button";
    b.dataset.keyboardOwner = "true";
    if (icon) b.appendChild(iconNode(icon));
    if (!icon || visible) b.appendChild(elOf("span", "", label));
    if (!icon || visible) b.setAttribute("aria-label", label);
    else labelButton(b, label);
    b.addEventListener("click", (event) => {
      event.stopPropagation();
      action(b);
    });
    return b;
  }

  function region(node, label) {
    node.setAttribute("role", "region");
    node.setAttribute("aria-label", label);
    node.tabIndex = 0;
    node.dataset.keyboardOwner = "true";
    return node;
  }

  // Never copy paths, file contents, chart values or exception messages
  // into a diagnostic. The same localized sentence is visible on screen.
  function problem(message, retry) {
    const note = elOf("div", "answer-media-note");
    const text = elOf("span", "", message);
    text.setAttribute("role", "status");
    note.append(text, control("copy", t("worker.copyDiagnostics", "진단 요약 복사"),
      (b) => void copyAndSay(b, message)));
    if (retry) note.appendChild(control("refresh", t("worker.retryLive", "다시 시도"), retry));
    return note;
  }

  async function save(button, format, data) {
    if (button.disabled) return;
    button.disabled = true;
    try {
      const bytes = await data();
      if (!bytes?.byteLength || bytes.byteLength > maxBytes) throw new Error();
      const path = await invoke("save_answer_media", bytes, { headers: { "x-answer-format": format } });
      if (typeof path !== "string" || !path) throw new Error();
      toast(t("media.saved", "다운로드 폴더에 저장했습니다."), "", {
        aux: basename(path),
        action: {
          label: t("media.reveal", "폴더에서 보기"),
          run: () => invoke("show_download", { path }).catch(() => showError(words.failed())),
        },
      });
    } catch {
      showError(t("media.saveError", "저장하지 못했습니다. 파일 크기와 다운로드 폴더를 확인하세요."));
    } finally {
      button.disabled = false;
    }
  }

  function download(format, data) {
    return control("download", words.save(format.toUpperCase()), (b) => void save(b, format, data));
  }

  let dismiss = null;
  function close() {
    if (!dismiss) return;
    const cleanup = dismiss;
    dismiss = null;
    cleanup();
    dialog.replaceChildren();
    hideModal(scrim);
  }

  function open(title, opener, body, cleanup, extras = []) {
    close();
    const head = elOf("div", "answer-media-head");
    const heading = elOf("strong", "answer-media-name", title);
    heading.id = "answer-media-title";
    const done = control("x", t("worker.imagePreviewClose", "미리보기 닫기 (Esc)"), close);
    done.id = "answer-media-close";
    head.append(heading, ...extras, done);
    dialog.replaceChildren(head, body);
    dismiss = cleanup;
    showModal(scrim, { opener, fallback: opener });
    return heading;
  }
  scrim.addEventListener("click", (event) => { if (event.target === scrim) close(); });

  // Move the same surface to preserve table order and the original handlers.
  function enlarge(frame, name, button) {
    const slot = elOf("div");
    slot.style.height = `${frame.getBoundingClientRect().height}px`;
    const scroll = frame.querySelector(".answer-media-pan, .md-table");
    const left = scroll?.scrollLeft;
    frame.replaceWith(slot);
    open(name, button, frame, () => {
      if (slot.isConnected) slot.replaceWith(frame);
      if (scroll) scroll.scrollLeft = left;
    });
  }

  function zoomPanel(change) {
    const bar = elOf("div", "answer-zoom");
    let zoom = 100;
    const set = (value) => {
      zoom = Math.min(300, Math.max(50, value));
      minus.disabled = zoom === 50;
      plus.disabled = zoom === 300;
      fit.firstElementChild.textContent = `${zoom}%`;
      change(zoom / 100);
    };
    const minus = control("minus", t("board.graph.zoomOut", "축소"), () => set(zoom - 25));
    const fit = control("", t("workspaceBoard.fit", "화면에 맞추기"), () => set(100));
    const plus = control("plus", t("board.graph.zoomIn", "확대"), () => set(zoom + 25));
    fit.firstElementChild.textContent = "100%";
    bar.append(minus, fit, plus);
    bar.reset = () => set(100);
    return bar;
  }

  // One resize notification for asynchronous media, using the existing
  // Mermaid landing contract. Never drag an away reader down to the foot.
  const sizes = new WeakMap();
  const resized = new ResizeObserver((entries) => {
    for (const entry of entries) {
      const frame = entry.target;
      const before = sizes.get(frame);
      const height = entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height;
      sizes.set(frame, height);
      if (!before || height <= 0 || height === before || !frame.isConnected) continue;
      frame.dispatchEvent(Object.assign(new Event("mmd-landed", { bubbles: true }), { grew: height - before }));
    }
  });

  // Newly drawn rows, rows returning from the shelf, and a detached
  // streaming tail all use the same lifecycle. Nothing global owns a chart.
  const visible = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      visible.unobserve(entry.target);
      entry.target.start();
    }
  }, { rootMargin: "180px" });
  class Figure extends HTMLElement {
    connectedCallback() {
      resized.observe(this);
      if (this.initial) visible.observe(this);
    }
    disconnectedCallback() {
      visible.unobserve(this);
      resized.unobserve(this);
      sizes.delete(this);
      this.releasePdf?.();
    }
    start() {
      if (!this.isConnected || !this.initial) return;
      const work = this.initial;
      this.initial = null;
      void work().catch(() => {
        if (this.isConnected) this.prepend(problem(words.failed(), () => {
          this.replaceChildren(this.original);
          this.initial = work;
          this.start();
        }));
      });
    }
  }
  window.customElements.define("zc-answer-figure", Figure);

  function frameFor(original, make) {
    const frame = elOf("zc-answer-figure", "answer-media");
    // The reading column sizes its direct child, including a wide table.
    if (original.classList.contains("helper-table")) frame.classList.add("helper-table");
    frame.dataset.keyboardOwner = "true";
    frame.original = original;
    frame.initial = () => make(frame);
    original.replaceWith(frame);
    frame.append(original);
  }

  function heading(frame, icon, name, body, actions) {
    const head = elOf("div", "answer-media-head");
    const fold = control(icon, name, () => {
      body.hidden = !body.hidden;
      actions.hidden = body.hidden;
      fold.setAttribute("aria-expanded", String(!body.hidden));
    }, true);
    fold.classList.add("answer-media-name");
    fold.setAttribute("aria-expanded", "true");
    fold.appendChild(iconNode("chevron"));
    const expand = control("maximize", t("media.expand", "크게 보기"), (b) => enlarge(frame, name, b));
    expand.classList.add("answer-media-expand");
    actions.appendChild(expand);
    head.append(fold, actions);
    return head;
  }

  function present(frame, { name, icon, preview, raw, extras = [], data }) {
    const actions = elOf("div", "answer-media-tools");
    const body = elOf("div", "answer-media-body");
    const head = heading(frame, icon, name, body, actions);
    const choices = new Map();
    let copySource;
    const choose = (key) => {
      const newBody = key === "source" ? frame.original : key === "data" ? data : preview;
      body.replaceChildren(newBody);
      for (const [mode, button] of choices) {
        button.setAttribute("aria-pressed", String(mode === key));
        if (!data) button.hidden = mode === key;
      }
      for (const b of extras) b.hidden = key !== "preview";
      // A displayed table already offers Markdown and CSV in its copy menu.
      if (copySource) copySource.hidden = key !== "source" && preview.classList.contains("helper-table");
    };
    const add = (key, label, symbol = "") => {
      const button = control(symbol, label, () => {
        choose(key);
        if (button.hidden) choices.get(key === "source" ? "preview" : "source").focus({ preventScroll: true });
      }, true);
      choices.set(key, button);
      actions.insertBefore(button, actions.lastElementChild);
    };
    if (raw != null) {
      add("preview", data ? words.chart() : words.preview());
      if (data) add("data", words.table());
      add("source", words.source(), "code");
      if (!frame.original.classList.contains("helper-code")) {
        copySource = control("copy", t("worker.copyCode", "코드 복사"), (b) => void copyAndSay(b, raw));
        actions.insertBefore(copySource, actions.lastElementChild);
      }
    }
    for (const button of extras) actions.insertBefore(button, actions.lastElementChild);
    choose("preview");
    frame.replaceChildren(head, body);
  }

  function sourceNode(raw) {
    return region(elOf("pre", "answer-source", raw), words.source());
  }

  function inspectable(frame, source, title, marker, content, extras = []) {
    frame.original = source;
    present(frame, { name: title, icon: marker, preview: content, raw: source.textContent, extras });
  }

  function csvButton(table) {
    return download("csv", () => new TextEncoder().encode("\uFEFF" + tableAsCsv(table, true)));
  }

  function sortable(table) {
    // The markdown painter emits direct tr children, unlike Chart.js's table.
    const [head, ...rows] = table.rows;
    if (rows.length < 2 || !head.cells.length) return;
    const last = rows.at(-1);
    const total = last.cells.length && cellText(last.cells[0]);
    if (total && (total === t("stats.total", "합계") || /^(?:grand total|total|total general)$/i.test(total))) rows.pop();
    let sorted = null;
    const collator = new Intl.Collator(undefined, { numeric: true });
    const compare = (a, b) => {
      const number = (v) => /^[+-]?\d+(?:,\d{3})*(?:\.\d+)?%?$/.test(v) ? Number(v.replace(/[,%]/g, "")) : NaN;
      const delta = number(a) - number(b);
      return Number.isFinite(delta) ? delta : collator.compare(a, b);
    };
    for (const cell of head.cells) {
      if (cell.querySelector("a, button, [role=button]")) continue;
      const label = t("media.sort", "{{column}} 정렬", { column: cellText(cell) });
      cell.dataset.keyboardOwner = "true";
      cell.dataset.tip = label;
      cell.tabIndex = 0;
      cell.setAttribute("aria-sort", "none");
      const order = () => {
        if (sorted && sorted !== cell) sorted.setAttribute("aria-sort", "none");
        const current = cell.getAttribute("aria-sort");
        const direction = current === "none" ? "ascending" : current === "ascending" ? "descending" : "none";
        cell.setAttribute("aria-sort", direction);
        sorted = cell;
        const ordered = rows.map((row) => ({ row, value: row.cells[cell.cellIndex] ? cellText(row.cells[cell.cellIndex]) : "" }));
        if (direction !== "none") ordered.sort((a, b) => compare(a.value, b.value) * (direction === "ascending" ? 1 : -1));
        const sortedRows = ordered.map((item) => item.row);
        if (table.tBodies.length) table.tBodies[0].prepend(...sortedRows);
        else head.after(...sortedRows);
      };
      cell.addEventListener("click", order);
      cell.addEventListener("keydown", (event) => {
        if (event.key !== " " && event.key !== "Enter") return;
        event.preventDefault();
        event.stopPropagation();
        order();
      });
    }
  }

  function tablePreview(table) {
    const holder = table.parentElement;
    if (!holder?.classList.contains("helper-table")) return;
    const raw = table.__source ?? tableAsMarkdown(table);
    frameFor(holder, async (frame) => {
      sortable(table);
      inspectable(frame, sourceNode(raw), words.table(), "ft-file-spreadsheet", holder, [csvButton(table)]);
    });
  }

  // Only the chart's own canvas and legend are live. Moving it to the
  // inspector or back to the virtual list drops Chart.js's event handlers.
  class Plot extends HTMLElement {
    connectedCallback() {
      this.theme = new MutationObserver(() => this.paint());
      this.theme.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
      this.paint();
    }
    disconnectedCallback() {
      this.theme.disconnect();
      this.chart?.destroy();
      this.chart = null;
    }
    paint() {
      this.chart?.destroy();
      this.chart = null;
      const spec = this.spec;
      const theme = window.AnswerCharts.readChartTheme(this);
      const css = getComputedStyle(this);
      // Conversation pages can override the window's default surface.
      theme.surface = css.getPropertyValue("--chat-ground").trim() || theme.surface;
      theme.palette = ["--answer-line", "--answer-compare", "--amber-900", "--green-900", "--ink-chalk", "--ink-mist"]
        .map((token) => css.getPropertyValue(token).trim());
      const config = window.AnswerCharts.buildChartConfig(spec, theme);
      const { data, options } = config;
      const round = ["doughnut", "pie"].includes(spec.type);
      if (options.scales?.x) {
        options.scales.x.grid.display = false;
        options.scales.x.ticks = { ...options.scales.x.ticks, maxRotation: 0, maxTicksLimit: 9 };
        options.scales.y.ticks = { ...options.scales.y.ticks, maxTicksLimit: 6 };
        options.scales.y.beginAtZero = true;
        if (spec.type === "scatter") options.scales.x.beginAtZero = true;
        if (options.scales.y1) options.scales.y1.beginAtZero = true;
      }
      options.plugins.legend.labels.usePointStyle = true;
      options.plugins.legend.align = "start";
      options.plugins.legend.labels.boxHeight = 8;
      options.plugins.legend.labels.pointStyleWidth = 8;
      options.plugins.legend.onClick = () => {};
      for (const [i, set] of data.datasets.entries()) {
        const type = set.type || spec.type;
        if (type === "bar") Object.assign(set, { borderRadius: 4, borderWidth: 0, maxBarThickness: 38 });
        if (type === "line" && !i && !set.fill && !spec.stacked) {
          set.fill = true;
          set.backgroundColor = ({ chart }) => {
            const area = chart.chartArea;
            if (!area) return "transparent";
            const wash = chart.ctx.createLinearGradient(0, area.top, 0, area.bottom);
            wash.addColorStop(0, theme.palette[0] + "30");
            wash.addColorStop(1, theme.palette[0] + "00");
            return wash;
          };
        }
        if (type === "line" || type === "radar") Object.assign(set, {
          pointRadius: set.data.length > 24 ? 0 : 3, pointHitRadius: 10, pointStyle: i % 2 ? "rectRot" : "circle",
          pointBackgroundColor: theme.surface, borderWidth: 2, borderDash: i % 2 ? [5, 5] : [], spanGaps: false,
        });
      }
      options.plugins.tooltip.enabled = false;
      const hover = (_, points) => {
        const point = points[0];
        if (point && this.index !== point.index) this.select(point.index, false);
      };
      options.onHover = hover;
      options.onClick = hover;
      if (round || spec.type === "scatter") options.interaction.mode = "nearest";
      // Include the surface in PNGs. A light viewer must not wash out
      // labels exported from a dark conversation.
      config.plugins = [{
        id: "answerPaper",
        beforeDraw({ ctx, width, height }) {
          ctx.save();
          ctx.fillStyle = theme.surface;
          ctx.fillRect(0, 0, width, height);
          ctx.restore();
        },
      }];
      if (spec.type === "line") config.plugins.push({
        id: "answerCursor",
        beforeDatasetsDraw: ({ ctx, chartArea }) => {
          const active = this.chart?.getDatasetMeta(0).data[this.index];
          if (!active || !chartArea) return;
          ctx.save();
          ctx.strokeStyle = theme.palette[0];
          ctx.globalAlpha = 0.55;
          ctx.setLineDash([3, 4]);
          ctx.beginPath();
          ctx.moveTo(active.x, chartArea.top);
          ctx.lineTo(active.x, chartArea.bottom);
          ctx.stroke();
          ctx.restore();
        },
      });
      this.chart = new window.ZCHART.Chart(this.canvas, config);
      this.select(this.index ?? 0);
    }
    select(position, highlight = true) {
      const { labels, datasets, yTitle, y1Title } = this.spec;
      const index = (position + labels.length) % labels.length;
      this.index = index;
      const values = datasets.map((set) => {
        const v = set.data[index];
        const value = v == null ? "—" : typeof v === "object" ? `(${v.x}, ${v.y})` : String(v);
        return `${set.label} ${value}${set.yAxisID === "y1" ? y1Title : yTitle}`;
      });
      this.readout.replaceChildren(elOf("strong", "", labels[index]));
      for (const value of values) this.readout.appendChild(elOf("span", "", value));
      if (highlight && this.chart) {
        this.chart.setActiveElements(datasets.flatMap((set, datasetIndex) =>
          set.data[index] == null ? [] : [{ datasetIndex, index }]));
        this.chart.update("none");
      }
    }
    build(spec, name) {
      this.spec = spec;
      const plot = elOf("div", "answer-plot");
      this.canvas = elOf("canvas");
      this.canvas.tabIndex = 0;
      this.canvas.setAttribute("role", "img");
      this.canvas.setAttribute("aria-label", t("media.points", "{{title}}. 좌우 방향키로 값을 확인하거나 표 보기를 선택하세요.", { title: name }));
      this.canvas.addEventListener("keydown", (event) => {
        if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
        event.preventDefault();
        event.stopPropagation();
        this.select(this.index + (event.key === "ArrowLeft" ? -1 : 1));
      });
      plot.appendChild(this.canvas);
      const row = elOf("div", "answer-media-tools answer-points");
      this.readout = elOf("span");
      this.readout.setAttribute("role", "status");
      row.append(
        control("chevron", t("media.previousPoint", "이전 값"), () => this.select(this.index - 1)),
        this.readout,
        control("chevron", t("media.nextPoint", "다음 값"), () => this.select(this.index + 1)),
      );
      this.append(plot, row);
    }
  }
  window.customElements.define("zc-answer-plot", Plot);

  async function pngOf(canvas) {
    const png = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
    return new Uint8Array(await png.arrayBuffer());
  }

  async function chartPreview(frame, raw, mermaid) {
    const chart = await loadVendorScript("./answer-charts.js", "AnswerCharts");
    const spec = mermaid ? chart.parseMermaidChart(raw) : chart.parseChartJson(raw);
    if (!spec) {
      frame.prepend(problem(words.invalid()));
      return;
    }
    const name = spec.title || words.chart();
    const table = chart.buildDataTable(spec);
    table.className = "md-table";
    table.setAttribute("aria-label", name);
    sortable(table);
    const data = region(elOf("div", "answer-table"), name);
    const tools = elOf("div", "answer-media-tools");
    tools.append(csvButton(table), control("copy", t("worker.tableCopy", "표 복사"), (b) => openTableCopyMenu(b, table)));
    data.append(table, tools);
    try {
      await loadVendorScript("./vendor/chart.js", "ZCHART");
    } catch {
      inspectable(frame, frame.original, name, "chart", data);
      frame.prepend(problem(words.failed()));
      return;
    }
    const plot = elOf("zc-answer-plot");
    plot.build(spec, name);
    const png = download("png", () => pngOf(plot.canvas));
    present(frame, { name, icon: "chart", preview: plot, raw, data, extras: [png] });
  }

  async function purify() {
    await loadDynamicScript("./vendor/purify.js", () => typeof window.DOMPurify?.sanitize === "function");
    return window.DOMPurify;
  }

  // Restrict the HTML example to formatting and native disclosure widgets.
  // No form targets, media, links or navigation. Even the isolated iframe
  // receives its own restrictive policy before seeing the example.
  async function htmlPreview(holder, raw) {
    const cleaner = await purify();
    const body = cleaner.sanitize(raw, {
      ALLOWED_TAGS: ["article", "section", "header", "footer", "main", "nav", "aside", "div", "span", "p",
        "pre", "code", "strong", "em", "b", "i", "s", "small", "sup", "sub", "h1", "h2", "h3", "h4",
        "h5", "h6", "ul", "ol", "li", "br", "hr", "blockquote", "details", "summary", "kbd", "dl", "dt",
        "dd", "table", "thead", "tbody", "tfoot", "tr", "td", "th", "caption", "figure", "figcaption", "style"],
      ALLOWED_ATTR: ["class", "style", "title", "dir", "lang", "colspan", "rowspan", "open"],
      ALLOW_DATA_ATTR: false, FORCE_BODY: true,
    });
    if (!body.trim()) {
      holder.prepend(problem(words.invalid()));
      return;
    }
    const frame = elOf("iframe", "answer-example");
    frame.setAttribute("sandbox", "");
    frame.setAttribute("referrerpolicy", "no-referrer");
    frame.title = t("media.example", "HTML 예시 · 스크립트와 외부 통신 차단");
    frame.srcdoc = `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"><style>body{font: 1rem/1.55 system-ui;overflow-wrap:anywhere}summary{cursor:pointer}</style></head><body>${body}</body></html>`;
    present(holder, { name: "HTML", icon: "code", raw, preview: frame });
  }

  async function mathPreview(frame, raw, formula) {
    if (formula.length > 4096) return;
    await loadDynamicScript("./vendor/katex.js", () => typeof window.katex?.render === "function");
    const name = t("media.formula", "수식");
    const view = region(elOf("div", "answer-formula"), name);
    try {
      window.katex.render(formula, view, {
        output: "mathml", displayMode: true, throwOnError: true, trust: false, strict: "error", maxExpand: 250, maxSize: 12,
      });
    } catch {
      frame.prepend(problem(words.invalid()));
      return;
    }
    present(frame, { name, icon: "code", raw, preview: view });
  }

  // Only predefined drawing primitives survive. A label from an answer
  // cannot become a link, a style sheet or an image request in the app.
  let diagramNumber = 0;
  async function extraDrawing(source) {
    if (source.length > 6000 || source.split("\n").length > 100) return null;
    const [cleaner, renderer] = await Promise.all([purify(), loadVendorScript("./vendor/answer-diagram.js", "AnswerDiagram")]);
    let markup;
    try {
      markup = renderer.renderMermaidSVG(source, {
        font: "system-ui", padding: 15, layerSpacing: 30, nodeSpacing: 34, transparent: true,
      });
    } catch {
      return null;
    }
    const fragment = cleaner.sanitize(markup, {
      RETURN_DOM_FRAGMENT: true, ALLOW_DATA_ATTR: false, ALLOW_ARIA_ATTR: false,
      ALLOWED_TAGS: ["svg", "defs", "polygon", "polyline", "circle", "ellipse", "path", "g", "rect", "line", "text", "tspan", "marker"],
      ALLOWED_ATTR: ["viewBox", "width", "height", "x", "y", "cx", "cy", "dx", "dy", "rx", "ry", "r",
        "x1", "y1", "x2", "y2", "points", "d", "stroke", "stroke-width", "stroke-linejoin", "stroke-dasharray",
        "fill", "transform", "font-weight", "font-size", "text-anchor", "marker-start", "marker-end", "orient",
        "refX", "refY", "markerWidth", "markerHeight", "id"],
    });
    const svg = fragment.firstElementChild;
    if (svg?.localName !== "svg" || !svg.querySelector("text")) return null;
    const { width, height } = svg.viewBox.baseVal;
    if (!(width > 0 && height > 0 && width < 16000 && height < 16000)) return null;
    const prefix = `answer-${++diagramNumber}-`;
    for (const item of [svg, ...svg.querySelectorAll("*")]) {
      if (item.id) item.id = prefix + item.id;
      for (const key of ["marker-start", "marker-end", "fill", "stroke"]) {
        const paint = item.getAttribute(key);
        if (!paint) continue;
        if (/^url\(#[\w-]+\)$/.test(paint)) item.setAttribute(key, paint.replace("#", "#" + prefix));
        else if (paint !== "none" && !/^var\(--[\w-]+\)$/.test(paint)) item.removeAttribute(key);
      }
    }
    svg.classList.add("answer-diagram");
    svg.setAttribute("role", "img");
    return svg;
  }

  function svgBytes(drawing) {
    const copy = drawing.cloneNode(true);
    const elements = [drawing, ...drawing.querySelectorAll("*")];
    [copy, ...copy.querySelectorAll("*")].forEach((mark, i) => {
      const style = getComputedStyle(elements[i]);
      mark.removeAttribute("style");
      for (const name of ["fill", "stroke", "stroke-width", "font-size", "font-weight", "stroke-dasharray"]) {
        const value = style.getPropertyValue(name);
        if (value && !value.includes("url(")) mark.setAttribute(name, value);
      }
      if (mark.localName === "text") mark.setAttribute("font-family", "system-ui, sans-serif");
    });
    return new TextEncoder().encode(new window.XMLSerializer().serializeToString(copy));
  }

  function pan(name, item, resize) {
    const panel = elOf("div");
    const view = region(elOf("div", "answer-media-pan"), name);
    view.append(item);
    panel.append(view, zoomPanel(resize));
    return panel;
  }

  function diagramPreview(frame, raw, drawing) {
    const name = t("media.diagram", "Mermaid 다이어그램");
    if (!drawing) {
      frame.prepend(problem(words.invalid()));
      return;
    }
    drawing.setAttribute("aria-label", [name, ...[...drawing.querySelectorAll("text")].slice(0, 12).map((n) => n.textContent)].join(" · "));
    const preview = pan(name, drawing, (scale) => {
      drawing.style.maxWidth = scale === 1 ? "" : "none";
      drawing.style.minWidth = scale === 1 ? "" : "0";
      drawing.style.width = scale === 1 ? "" : `${Math.round(drawing.viewBox.baseVal.width * scale)}px`;
    });
    inspectable(frame, sourceNode(raw), name, "git-fork", preview, [download("svg", () => svgBytes(drawing))]);
  }

  function imagePreview(img) {
    const host = img.parentElement;
    if (!host?.classList.contains("md-para") || host.childNodes.length !== 1 || !img.isConnected) return;
    const name = img.alt || t("media.image", "이미지");
    const type = /^data:image\/(png|jpeg|gif|webp);base64,/.exec(img.src)?.[1];
    const extras = type ? [download(type, () => Uint8Array.from(atob(img.src.split(",")[1]), (c) => c.charCodeAt(0)))] : [download("png", () => {
      const canvas = elOf("canvas");
      const ratio = Math.min(1, 4096 / Math.max(img.naturalWidth, img.naturalHeight));
      canvas.width = Math.max(1, Math.round(img.naturalWidth * ratio));
      canvas.height = Math.max(1, Math.round(img.naturalHeight * ratio));
      canvas.getContext("2d").drawImage(img, 0, 0, canvas.width, canvas.height);
      return pngOf(canvas);
    })];
    frameFor(host, async (frame) => {
      const resize = (scale) => {
        img.style.maxWidth = `${scale * 100}%`;
        img.style.width = `${img.naturalWidth * scale}px`;
      };
      const preview = pan(name, img, resize);
      present(frame, { name, icon: "image", preview, extras });
    });
  }

  // A local classic worker is permitted by the existing CSP. Some WebViews
  // will not let a worker load from their custom URL scheme. In that case
  // use PDF.js's own local, in-process fallback with the identical asset.
  async function pdfPort() {
    let port;
    try {
      port = new window.Worker("./vendor/pdf.worker.js");
      await new Promise((resolve, reject) => {
        const timeout = setTimeout(reject, 2000);
        port.onmessage = ({ data }) => {
          if (data?.action !== "ready") return;
          clearTimeout(timeout);
          resolve();
        };
        port.onerror = (event) => { event.preventDefault(); clearTimeout(timeout); reject(); };
      });
      port.onmessage = port.onerror = null;
      return port;
    } catch {
      port?.terminate();
      await loadVendorScript("./vendor/pdf.worker.js", "pdfjsWorker");
      return null;
    }
  }

  function pdfCard(node) {
    const p = node.parentElement;
    if (!p?.classList.contains("md-para") || p.childNodes.length !== 1) return;
    const card = elOf("zc-answer-figure", "answer-media answer-document");
    card.dataset.keyboardOwner = "true";
    const head = elOf("div", "answer-media-head");
    const { path } = node.__pdf;
    const inline = control("eye", words.preview(), (b) => {
      if (card.releasePdf) card.releasePdf();
      else {
        b.setAttribute("aria-expanded", "true");
        pdf(b, path, node.__pdf.page, card);
      }
    });
    inline.setAttribute("aria-expanded", "false");
    const quickSave = download("pdf", async () => new Uint8Array(await invoke("read_answer_pdf", { path })));
    node.classList.add("answer-pdf-file");
    if (!node.querySelector(".icon")) node.prepend(iconNode("ft-file-text"));
    node.appendChild(iconNode("chevron"));
    head.append(node, inline, quickSave);
    p.replaceWith(card);
    card.appendChild(head);
  }

  function pdf(link, path, initialPage, card = null) {
    if (!link.isConnected) return;
    const view = elOf("div", "answer-pdf");
    const page = region(elOf("div", "answer-media-pan"), "PDF");
    const footer = elOf("div", "answer-media-tools answer-pages");
    const previous = control("chevron", t("media.previousPage", "이전 쪽"), () => turn(-1));
    const next = control("chevron", t("media.nextPage", "다음 쪽"), () => turn(1));
    const counter = elOf("span");
    counter.setAttribute("role", "status");
    const pager = elOf("div", "answer-media-tools");
    pager.append(previous, counter, next);
    const mode = control("ft-file-text", words.text(), () => {
      asText = !asText;
      const label = asText ? words.preview() : words.text();
      labelButton(mode, label);
      mode.lastElementChild.textContent = label;
      mode.setAttribute("aria-pressed", String(asText));
      void paint();
    }, true);
    const controls = zoomPanel((zoom) => { scale = zoom; void paint(); });
    const pick = control("folder-open", t("media.selectPdf", "다른 PDF 열기"), () => {
      const input = elOf("input");
      input.type = "file";
      input.accept = ".pdf,application/pdf";
      input.addEventListener("change", () => {
        if (input.files[0] && view.isConnected) void read(input.files[0]);
      });
      input.click();
    });
    const savePdf = download("pdf", () => bytes);
    let ticket = 0;
    let draw = 0;
    let task, port, worker, bytes, doc;
    let n, scale, asText, original;
    let width = 0;
    // Painting changes both the page canvas and the containing answer.
    // Coalesce width changes outside the ResizeObserver delivery frame.
    let pending = 0;
    const measure = new ResizeObserver(() => {
      if (!doc || pending || asText || !page.clientWidth || page.clientWidth === width) return;
      pending = requestAnimationFrame(() => {
        pending = 0;
        if (doc && !asText && page.clientWidth && page.clientWidth !== width) void paint();
      });
    });

    function dispose() {
      ++ticket;
      ++draw;
      cancelAnimationFrame(pending);
      pending = 0;
      render?.cancel();
      if (task) void task.destroy().catch(() => {});
      worker?.destroy();
      port?.terminate();
      render = task = worker = port = doc = bytes = null;
    }

    function report(message) {
      page.replaceChildren(problem(message, () => void read(null)));
      footer.hidden = true;
      mode.disabled = true;
    }

    function turn(delta) {
      if (!doc || n + delta < 1 || n + delta > doc.numPages) return;
      n += delta;
      void paint();
    }

    let render;
    async function paint() {
      if (!doc) return;
      const now = ++draw;
      render?.cancel();
      render = null;
      width = page.clientWidth;
      counter.textContent = `${n} / ${doc.numPages}`;
      if (original) {
        const owner = card?.querySelector(".answer-pdf-link") ?? link;
        if (owner.__pdf) owner.__pdf.page = n;
      }
      previous.disabled = n === 1;
      next.disabled = n === doc.numPages;
      controls.hidden = asText;
      const label = t("media.page", "PDF {{n}}쪽", { n });
      page.setAttribute("aria-label", label);
      try {
        const one = await doc.getPage(n);
        if (now !== draw) return;
        if (asText) {
          const text = await one.getTextContent();
          if (now !== draw) return;
          const lines = text.items.map((item) => (item.str ?? "") + (item.hasEOL ? "\n" : "")).join("").trim();
          page.replaceChildren(elOf("pre", "answer-source", lines || t("media.noText", "이 쪽에서 읽을 수 있는 글자가 없습니다.")));
        } else {
          const first = one.getViewport({ scale: 1 });
          const ratio = first.height / first.width;
          if (!(ratio > 0.02 && ratio < 50)) throw new Error();
          const css = getComputedStyle(page);
          const available = width - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
          const limit = parseFloat(css.maxHeight) - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
          const fit = Number.isFinite(limit) ? Math.min(available, limit / ratio) : available;
          const w = Math.max(1, Math.floor(fit * scale));
          const h = w * ratio;
          const dpi = Math.min(window.devicePixelRatio || 1, 2, Math.sqrt(10000000 / (w * h)), 8192 / Math.max(w, h));
          const viewport = one.getViewport({ scale: w * dpi / first.width });
          const canvas = elOf("canvas");
          canvas.width = Math.ceil(viewport.width);
          canvas.height = Math.ceil(viewport.height);
          canvas.style.width = `${w}px`;
          canvas.style.height = `${Math.round(h)}px`;
          canvas.setAttribute("role", "img");
          canvas.setAttribute("aria-label", label);
          render = one.render({ canvas, canvasContext: canvas.getContext("2d"), viewport });
          await render.promise;
          if (now !== draw) return;
          render = null;
          page.replaceChildren(canvas);
        }
        page.scrollTo(0, 0);
        one.cleanup();
      } catch {
        if (now === draw) report(words.failed());
      }
    }

    async function read(file, documentPath = path) {
      dispose();
      const requested = ticket;
      mode.disabled = savePdf.disabled = footer.hidden = true;
      scale = 1;
      asText = false;
      controls.reset();
      mode.lastElementChild.textContent = words.text();
      labelButton(mode, words.text());
      mode.setAttribute("aria-pressed", "false");
      original = !file && documentPath === path;
      headingNode.textContent = file?.name || basename(documentPath);
      page.replaceChildren(elOf("span", "answer-loading", t("media.loading", "PDF를 여는 중…")));
      try {
        if (file && (!/\.pdf$/i.test(file.name) || file.size > maxBytes)) throw new Error("limit");
        const data = new Uint8Array(file ? await file.arrayBuffer() : await invoke("read_answer_pdf", { path: documentPath }));
        if (requested !== ticket) return;
        if (!data.length || data.byteLength > maxBytes) throw new Error();
        const api = await loadVendorScript("./vendor/pdf.js", "pdfjsLib");
        if (requested !== ticket) return;
        const channel = await pdfPort();
        if (requested !== ticket) { channel?.terminate(); return; }
        port = channel;
        worker = port ? api.PDFWorker.create({ port }) : undefined;
        bytes = data;
        task = api.getDocument({
          data: data.slice(), worker, isEvalSupported: false, enableXfa: false,
          useWorkerFetch: false, useWasm: false, isOffscreenCanvasSupported: false,
          stopAtErrors: true, maxImageSize: 16777216,
        });
        const result = await task.promise;
        if (requested !== ticket) return;
        doc = result;
        n = file || documentPath !== path ? 1 : Math.max(1, Math.min(doc.numPages, initialPage));
        mode.disabled = savePdf.disabled = footer.hidden = false;
        void paint();
      } catch (error) {
        if (requested !== ticket) return;
        const reason = error?.name === "PasswordException" ? words.locked()
          : error === "limit" || error?.message === "limit" ? words.size() : words.unavailable();
        dispose();
        report(reason);
      }
    }

    footer.append(pager, controls);
    view.append(page, footer);
    view.addEventListener("dragover", (event) => event.preventDefault());
    view.addEventListener("drop", (event) => {
      event.preventDefault();
      if (event.dataTransfer.files.length === 1) void read(event.dataTransfer.files[0]);
    });
    view.__dropPdf = (file) => { if (view.isConnected) void read(null, file); };
    const key = (event) => {
      if (event.altKey || event.metaKey || event.ctrlKey || event.isComposing || (!asText && scale !== 1)) return;
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      event.stopPropagation();
      turn(event.key === "ArrowLeft" ? -1 : 1);
    };
    let headingNode;
    const keyboard = card ? view : dialog;
    const release = () => {
      keyboard.removeEventListener("keydown", key);
      measure.disconnect();
      dispose();
    };
    if (card) {
      const row = card.firstElementChild;
      const top = elOf("div", "answer-media-head");
      const fold = control("chevron", t("media.collapse", "PDF 접기"), () => card.releasePdf());
      fold.setAttribute("aria-expanded", "true");
      fold.classList.add("answer-pdf-fold");
      headingNode = elOf("strong", "answer-media-name");
      const expand = control("maximize", t("media.expand", "크게 보기"),
        (b) => enlarge(view, headingNode.textContent, b));
      expand.classList.add("answer-media-expand");
      top.append(fold, headingNode, mode, pick, savePdf, expand);
      row.hidden = true;
      view.prepend(top);
      card.appendChild(view);
      card.releasePdf = () => {
        if (dialog.contains(view)) close();
        release();
        view.remove();
        row.hidden = false;
        link.setAttribute("aria-expanded", "false");
        if (link.isConnected) link.focus({ preventScroll: true });
        card.releasePdf = null;
      };
      if (document.activeElement === link || document.activeElement === document.body) fold.focus({ preventScroll: true });
    } else headingNode = open(basename(path), link, view, release, [mode, pick, savePdf]);
    keyboard.addEventListener("keydown", key);
    measure.observe(page);
    void read(null);
  }

  // The Rust renderer still owns supported diagrams, its cache and its
  // visibility scheduler. Only extend a completed drawing, never its code
  // placeholder or the source on a failed/unsupported layout.
  function nativeDiagram(block, raw) {
    const enhance = () => {
      const drawing = block.querySelector("svg.mmd");
      if (!drawing) return;
      const frame = elOf("zc-answer-figure", "answer-media");
      frame.dataset.keyboardOwner = "true";
      block.append(frame);
      diagramPreview(frame, raw, drawing);
    };
    if (block.querySelector("svg.mmd")) enhance();
    else {
      const changed = new MutationObserver(() => { changed.disconnect(); enhance(); });
      changed.observe(block, { childList: true });
    }
  }

  function dress(prose) {
    for (const node of prose.figures ?? []) {
      if (node.__diagram) {
        nativeDiagram(node.__diagram, node.textContent);
        continue;
      }
      if (!node.isConnected) continue;
      if (node.classList.contains("answer-pdf-link")) {
        pdfCard(node);
        continue;
      }
      if (node.localName === "img") {
        if (node.complete && node.naturalWidth) imagePreview(node);
        else node.addEventListener("load", () => imagePreview(node), { once: true });
        continue;
      }
      const raw = node.textContent;
      if (raw.length > sourceLimit) continue;
      if (node.localName === "p") {
        frameFor(node, (frame) => mathPreview(frame, raw, raw.trim().slice(2, -2)));
        continue;
      }
      const code = node.parentElement;
      if (!code?.classList.contains("helper-code")) continue;
      const kind = node.dataset.language?.toLowerCase();
      if (kind === "mermaid" && !node.__extendedDiagram) continue;
      // Keep executable examples as code. Offer a static view in the
      // existing bar without adding a second toolbar or loading a renderer.
      if (kind === "html" && /<(?:script|iframe|form)\b/i.test(raw)) {
        const language = code.querySelector(".helper-code-lang");
        const show = elOf("button", "helper-code-lang answer-html-preview", `HTML · ${words.preview()}`);
        show.type = "button";
        show.dataset.keyboardOwner = "true";
        show.addEventListener("click", () => {
          const focused = document.activeElement === show;
          show.replaceWith(language);
          frameFor(code, async (frame) => {
            await htmlPreview(frame, raw);
            if (focused && document.activeElement === document.body) frame.querySelector("button")?.focus({ preventScroll: true });
          });
        });
        language.replaceWith(show);
        continue;
      }
      frameFor(code, async (frame) => {
        if (kind === "html") await htmlPreview(frame, raw);
        else if (["math", "latex", "tex"].includes(kind)) await mathPreview(frame, raw, raw);
        else if (kind === "mermaid" && !/^\s*(?:%%[^\n]*\n\s*)*(?:xychart(?:-beta)?|pie)\b/i.test(raw)) {
          diagramPreview(frame, raw, await extraDrawing(raw));
        } else await chartPreview(frame, raw, kind === "mermaid");
      });
    }
    for (const table of prose.tables) if (table.isConnected) tablePreview(table);
  }
  return { ready, dress, close, pdf };
})();
