/* A bot's reply drawn as markdown, with safe inline charts and diagrams.
 *
 * The words are read by the window's bundled reader (`../vendor/markdown.js` — `window.MDIT.parse` answers
 * markdown-it's tokens) and drawn here a node at a time, the way the main window draws an answer
 * (`paintMarkdownTokens`, `shell-doc.js`). What a bot writes is not to be trusted, so nothing on this path reaches the
 * browser's HTML parser:
 *   - a tag the bot wrote arrives as a token and is drawn as the characters it is;
 *   - a link is drawn only for an http or https address, and opens outside this window;
 *   - remote images are never fetched: only local workspace images load via `read_image_file`;
 *   - `chart` / `chartjs` JSON and Mermaid `xychart-beta` / `pie` blocks draw onto `<canvas>` via lazy-loaded
 *     Chart.js (`../vendor/chart.js`);
 *   - Mermaid `flowchart` / `sequenceDiagram` blocks lay out in Rust (`render_mermaid`) and build SVG marks
 *     through `createElementNS` + `textContent`;
 *   - every word reaches the page through a text node.
 * A code block's copy button only writes to the clipboard; this window reads none. */
window.BOTS_MARKDOWN = (function () {
  const COPIED_MS = 1500;
  const SVG_NS = "http://www.w3.org/2000/svg";
  const CHART_TYPES = new Set(["line", "bar", "pie", "doughnut", "radar", "scatter"]);
  const activeCharts = new WeakMap();
  const mountedChartHosts = new Set();
  let chartVendorPromise = null;
  let invokerGetter = null;

  function element(tag, className) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    return node;
  }

  function resolveInvoke() {
    if (typeof invokerGetter === "function") return invokerGetter();
    if (typeof window.__TAURI__?.core?.invoke === "function") return window.__TAURI__.core.invoke;
    return null;
  }

  function invokeCommand(cmd, args) {
    if (typeof window.__ANSWER__?.[cmd] === "function") {
      return Promise.resolve(window.__ANSWER__[cmd](args));
    }
    const inv = resolveInvoke();
    if (typeof inv === "function") return Promise.resolve(inv(cmd, args));
    return Promise.reject(new Error(`invoke unavailable for ${cmd}`));
  }

  /* Lazy-loads vendored tree-shaken Chart.js (`../vendor/chart.js`) once on first chart fence. */
  function loadChartVendor() {
    if (window.ZCHART?.Chart) return Promise.resolve(window.ZCHART.Chart);
    if (chartVendorPromise) return chartVendorPromise;
    chartVendorPromise = new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = "../vendor/chart.js";
      script.async = true;
      script.addEventListener("load", () => {
        if (window.ZCHART?.Chart) resolve(window.ZCHART.Chart);
        else reject(new Error("Chart.js vendor did not expose window.ZCHART"));
      });
      script.addEventListener("error", () => {
        chartVendorPromise = null;
        reject(new Error("failed loading ../vendor/chart.js"));
      });
      document.head.appendChild(script);
    });
    return chartVendorPromise;
  }

  /* Reads live Geist theme colors from `ui/tokens.css` so charts follow dark and light themes with zero hex literals. */
  function readChartTheme() {
    const style = getComputedStyle(document.documentElement);
    const tok = (name) => style.getPropertyValue(name).trim();
    const ink = tok("--ink-chalk") || "currentColor";
    const mist = tok("--ink-mist") || ink;
    const grid = tok("--edge-rule") || mist;
    const surface = tok("--surface-deck") || "transparent";
    const palette = [
      tok("--signal-you-ink"),
      tok("--signal-ready"),
      tok("--signal-wait"),
      tok("--signal-done"),
      tok("--signal-halt-ink"),
      tok("--ink-chalk"),
    ].filter(Boolean);
    return { ink, mist, grid, surface, palette: palette.length ? palette : [ink] };
  }

  function colorAlpha(color, alpha) {
    if (!color) return color;
    const m = /^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/i.exec(color);
    if (m) return `rgba(${m[1]}, ${m[2]}, ${m[3]}, ${alpha})`;
    if (/^#[0-9a-f]{6}$/i.test(color)) {
      const r = parseInt(color.slice(1, 3), 16);
      const g = parseInt(color.slice(3, 5), 16);
      const b = parseInt(color.slice(5, 7), 16);
      return `rgba(${r}, ${g}, ${b}, ${alpha})`;
    }
    return color;
  }

  /* Where a link may go: an http or https address and nothing else. A bot's `javascript:`, `data:` or `file:` address,
   * or one with no host, is no link. */
  function safeHref(raw) {
    try {
      const url = new URL(String(raw ?? "").trim());
      return (url.protocol === "https:" || url.protocol === "http:") && url.hostname ? url.href : null;
    } catch {
      return null;
    }
  }

  /* Safe local image path: rejects remote URLs, data/blob/javascript URIs, and traversal noise. */
  function safeLocalImagePath(raw) {
    const src = String(raw ?? "").trim();
    if (!src || /^[a-z][a-z0-9+.-]*:/i.test(src) || src.startsWith("//")) return null;
    if (!/\.(?:png|jpe?g|webp|gif|svg)$/i.test(src.split(/[?#]/, 1)[0])) return null;
    return src.split(/[?#]/, 1)[0];
  }

  /* A fence's language label: the first word of its info string, when that is a plain name. */
  function languageOf(info) {
    const word = String(info ?? "").trim().split(/\s+/, 1)[0];
    return /^[\w#+.-]{1,24}$/.test(word) ? word : "";
  }

  function copyButton(code, words) {
    const button = element("button", "bots-md-copy");
    button.type = "button";
    button.textContent = words.copy;
    let reset = 0;
    button.addEventListener("click", async () => {
      if (!navigator.clipboard?.writeText) return;
      try {
        await navigator.clipboard.writeText(code);
      } catch {
        return;
      }
      button.textContent = words.copied;
      clearTimeout(reset);
      reset = setTimeout(() => {
        button.textContent = words.copy;
      }, COPIED_MS);
    });
    return button;
  }

  function codeBlock(parent, token, words) {
    const code = token.content.endsWith("\n") ? token.content.slice(0, -1) : token.content;
    const box = parent.appendChild(element("div", "bots-md-codeblock"));
    const bar = box.appendChild(element("div", "bots-md-codebar"));
    bar.appendChild(element("span", "bots-md-lang")).textContent = token.type === "fence" ? languageOf(token.info) : "";
    bar.appendChild(copyButton(code, words));
    const pre = box.appendChild(element("pre", "bots-md-code"));
    pre.tabIndex = 0;
    pre.appendChild(document.createElement("code")).textContent = code;
    return box;
  }

  function sanitizeDatum(value, type) {
    if (typeof value === "number" && Number.isFinite(value)) return value;
    if (value === null) return null;
    if (type === "scatter" && value && typeof value === "object") {
      const x = Number(value.x);
      const y = Number(value.y);
      if (Number.isFinite(x) && Number.isFinite(y)) return { x, y };
    }
    const num = Number(value);
    return value !== "" && value !== undefined && Number.isFinite(num) ? num : null;
  }

  /* Normalizes either Chart.js `{ type, data: { labels, datasets }, options }` or simplified
   * `{ type, title, labels, series: [{ name, data|values }] }` into a pure-data Chart.js spec. */
  function parseChartJson(raw) {
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const rawType = String(parsed.type || "line").trim().toLowerCase();
    const type = rawType === "area" ? "line" : rawType;
    if (!CHART_TYPES.has(type)) return null;

    const srcData = parsed.data && typeof parsed.data === "object" ? parsed.data : parsed;
    const rawLabels = Array.isArray(srcData.labels) ? srcData.labels
      : Array.isArray(parsed.labels) ? parsed.labels
      : Array.isArray(parsed.x) ? parsed.x : [];
    const labels = rawLabels.slice(0, 120).map((v) => String(v ?? ""));

    const rawSets = Array.isArray(srcData.datasets) ? srcData.datasets
      : Array.isArray(parsed.datasets) ? parsed.datasets
      : Array.isArray(parsed.series) ? parsed.series : null;
    if (!rawSets || !rawSets.length) return null;

    const datasets = [];
    for (const ds of rawSets.slice(0, 12)) {
      if (!ds || typeof ds !== "object") continue;
      const arr = Array.isArray(ds.data) ? ds.data : Array.isArray(ds.values) ? ds.values : null;
      if (!arr || !arr.length) continue;
      const dsType = typeof ds.type === "string" && CHART_TYPES.has(ds.type.toLowerCase()) ? ds.type.toLowerCase() : undefined;
      const data = arr.slice(0, 120).map((v) => sanitizeDatum(v, dsType || type));
      if (!data.some((v) => v !== null)) continue;
      datasets.push({
        label: String(ds.label ?? ds.name ?? `Series ${datasets.length + 1}`).slice(0, 80),
        data,
        ...(dsType ? { type: dsType } : {}),
        ...(typeof ds.yAxisID === "string" && /^y\d*$/i.test(ds.yAxisID) ? { yAxisID: ds.yAxisID } : {}),
        fill: Boolean(ds.fill || rawType === "area"),
        tension: typeof ds.tension === "number" && Number.isFinite(ds.tension) ? Math.min(0.5, Math.max(0, ds.tension)) : (type === "line" ? 0.25 : 0),
      });
    }
    if (!datasets.length) return null;

    const titleText = typeof parsed.title === "string" ? parsed.title.trim()
      : typeof parsed.options?.plugins?.title?.text === "string" ? parsed.options.plugins.title.text.trim()
      : "";
    const stacked = Boolean(parsed.stacked || parsed.options?.scales?.x?.stacked || parsed.options?.scales?.y?.stacked);
    const yAxes = new Set(datasets.map((d) => d.yAxisID).filter(Boolean));
    const scaleMeta = parsed.options?.scales && typeof parsed.options.scales === "object" ? parsed.options.scales : {};
    return {
      type,
      title: titleText.slice(0, 120),
      labels: labels.length ? labels : datasets[0].data.map((_, i) => String(i + 1)),
      datasets,
      stacked,
      dualAxis: yAxes.has("y1") || Boolean(scaleMeta.y1),
      yTitle: typeof scaleMeta.y?.title?.text === "string" ? scaleMeta.y.title.text.slice(0, 60) : "",
      y1Title: typeof scaleMeta.y1?.title?.text === "string" ? scaleMeta.y1.title.text.slice(0, 60) : "",
    };
  }

  function parseBracketList(raw) {
    const inner = raw.trim().replace(/^\[/, "").replace(/\]$/, "");
    const out = [];
    let cur = "";
    let quote = "";
    for (let i = 0; i < inner.length; i += 1) {
      const ch = inner[i];
      if (quote) {
        if (ch === quote) quote = "";
        else cur += ch;
      } else if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === ",") {
        if (cur.trim()) out.push(cur.trim());
        cur = "";
      } else {
        cur += ch;
      }
    }
    if (cur.trim()) out.push(cur.trim());
    return out;
  }

  /* Converts Mermaid `xychart-beta` / `xychart` or `pie` syntax into a normalized Chart.js spec. */
  function parseMermaidChart(source) {
    const lines = String(source ?? "")
      .split(/\r?\n/)
      .map((line) => line.replace(/%%.*$/, "").trim())
      .filter(Boolean);
    if (!lines.length) return null;
    const head = lines[0];
    if (/^pie\b/i.test(head)) {
      let title = head.replace(/^pie\b(?:\s+showData)?/i, "").trim().replace(/^["']|["']$/g, "");
      const labels = [];
      const values = [];
      for (const line of lines.slice(1)) {
        const tm = /^title\s+(.+)$/i.exec(line);
        if (tm) {
          title = tm[1].trim().replace(/^["']|["']$/g, "");
          continue;
        }
        const m = /^["']?([^"':]+)["']?\s*:\s*(-?\d+(?:\.\d+)?)/.exec(line);
        if (m) {
          labels.push(m[1].trim());
          values.push(Number(m[2]));
        }
      }
      if (!values.length) return null;
      return {
        type: "pie",
        title: title.slice(0, 120),
        labels,
        datasets: [{ label: title || "Value", data: values, fill: false, tension: 0 }],
        stacked: false,
        dualAxis: false,
        yTitle: "",
        y1Title: "",
      };
    }
    if (/^xychart(?:-beta)?\b/i.test(head)) {
      let title = "";
      let labels = [];
      let yTitle = "";
      const datasets = [];
      for (const line of lines.slice(1)) {
        const tm = /^title\s+["']?(.+?)["']?$/i.exec(line);
        if (tm) {
          title = tm[1].trim();
          continue;
        }
        const xm = /^x-axis\s+(?:["'][^"']*["']\s+)?(\[[^\]]+\])/i.exec(line);
        if (xm) {
          labels = parseBracketList(xm[1]);
          continue;
        }
        const ym = /^y-axis\s+["']([^"']+)["']/i.exec(line);
        if (ym) {
          yTitle = ym[1].trim();
          continue;
        }
        const sm = /^(bar|line)\s+(?:["']([^"']+)["']\s+)?(\[[^\]]+\])/i.exec(line);
        if (sm) {
          const kind = sm[1].toLowerCase();
          const nums = parseBracketList(sm[3]).map((v) => sanitizeDatum(v, kind));
          if (nums.some((v) => v !== null)) {
            datasets.push({
              label: (sm[2] || `${kind.toUpperCase()} ${datasets.length + 1}`).slice(0, 80),
              type: kind,
              data: nums,
              fill: false,
              tension: kind === "line" ? 0.25 : 0,
            });
          }
        }
      }
      if (!datasets.length) return null;
      const primaryType = datasets.every((d) => d.type === "bar") ? "bar" : "line";
      return {
        type: primaryType,
        title: title.slice(0, 120),
        labels: labels.length ? labels : datasets[0].data.map((_, i) => String(i + 1)),
        datasets,
        stacked: false,
        dualAxis: false,
        yTitle: yTitle.slice(0, 60),
        y1Title: "",
      };
    }
    return null;
  }

  function buildChartConfig(spec, theme) {
    const radial = spec.type === "pie" || spec.type === "doughnut";
    const datasets = spec.datasets.map((ds, idx) => {
      const base = theme.palette[idx % theme.palette.length];
      if (radial) {
        const colors = ds.data.map((_, i) => theme.palette[i % theme.palette.length]);
        return {
          label: ds.label,
          data: ds.data,
          backgroundColor: colors.map((c) => colorAlpha(c, 0.78)),
          borderColor: theme.surface,
          borderWidth: 2,
        };
      }
      const isBar = (ds.type || spec.type) === "bar";
      return {
        label: ds.label,
        data: ds.data,
        ...(ds.type ? { type: ds.type } : {}),
        ...(ds.yAxisID ? { yAxisID: ds.yAxisID } : {}),
        borderColor: base,
        backgroundColor: colorAlpha(base, isBar ? 0.7 : 0.16),
        borderWidth: isBar ? 1 : 2,
        pointRadius: isBar ? 0 : 3,
        pointHoverRadius: isBar ? 0 : 5,
        fill: ds.fill,
        tension: ds.tension,
      };
    });

    const scales = radial
      ? undefined
      : spec.type === "radar"
        ? {
            r: {
              grid: { color: theme.grid },
              angleLines: { color: theme.grid },
              pointLabels: { color: theme.ink, font: { size: 11 } },
              ticks: { color: theme.mist, backdropColor: "transparent", font: { size: 10 } },
            },
          }
        : {
            x: {
              stacked: spec.stacked,
              ticks: { color: theme.mist, font: { size: 11 } },
              grid: { color: theme.grid },
            },
            y: {
              stacked: spec.stacked,
              position: "left",
              ticks: { color: theme.mist, font: { size: 11 } },
              grid: { color: theme.grid },
              ...(spec.yTitle ? { title: { display: true, text: spec.yTitle, color: theme.mist, font: { size: 11 } } } : {}),
            },
            ...(spec.dualAxis
              ? {
                  y1: {
                    position: "right",
                    ticks: { color: theme.mist, font: { size: 11 } },
                    grid: { drawOnChartArea: false },
                    ...(spec.y1Title ? { title: { display: true, text: spec.y1Title, color: theme.mist, font: { size: 11 } } } : {}),
                  },
                }
              : {}),
          };

    return {
      type: spec.type,
      data: { labels: spec.labels, datasets },
      options: {
        responsive: true,
        maintainAspectRatio: false,
        animation: false,
        interaction: { mode: radial ? "nearest" : "index", intersect: false },
        plugins: {
          legend: {
            display: radial || datasets.length > 1,
            labels: { color: theme.ink, boxWidth: 10, padding: 12, font: { size: 11 } },
          },
          title: { display: false },
          tooltip: { enabled: true },
        },
        ...(scales ? { scales } : {}),
      },
    };
  }

  function buildDataTable(spec) {
    const wrap = element("div", "bots-md-table-wrap bots-md-chart-table");
    wrap.hidden = true;
    const table = wrap.appendChild(element("table", "bots-md-table"));
    const thead = table.appendChild(document.createElement("thead"));
    const headRow = thead.appendChild(document.createElement("tr"));
    headRow.appendChild(document.createElement("th")).textContent = "#";
    for (const ds of spec.datasets) {
      headRow.appendChild(document.createElement("th")).textContent = ds.label;
    }
    const tbody = table.appendChild(document.createElement("tbody"));
    spec.labels.forEach((label, rowIdx) => {
      const tr = tbody.appendChild(document.createElement("tr"));
      tr.appendChild(document.createElement("td")).textContent = label;
      for (const ds of spec.datasets) {
        const val = ds.data[rowIdx];
        const cell = tr.appendChild(document.createElement("td"));
        cell.textContent = val === null || val === undefined ? "—" : typeof val === "object" ? `${val.x}, ${val.y}` : String(val);
      }
    });
    return wrap;
  }

  function mountChart(box, canvas, spec) {
    const existing = activeCharts.get(box);
    if (existing) {
      existing.destroy();
      activeCharts.delete(box);
    }
    const ChartCtor = window.ZCHART?.Chart;
    if (!ChartCtor || !box.isConnected) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const chart = new ChartCtor(ctx, buildChartConfig(spec, readChartTheme()));
    activeCharts.set(box, chart);
    box._chartSpec = spec;
    box._chartCanvas = canvas;
    mountedChartHosts.add(box);
  }

  function chartBlock(parent, spec, rawCode, langLabel, words) {
    const box = parent.appendChild(element("figure", "bots-md-chart"));
    const bar = box.appendChild(element("figcaption", "bots-md-codebar"));
    bar.appendChild(element("span", "bots-md-lang")).textContent = spec.title || langLabel;
    const controls = bar.appendChild(element("span", "bots-md-chart-actions"));
    const tableWrap = buildDataTable(spec);
    const toggleBtn = element("button", "bots-md-copy");
    toggleBtn.type = "button";
    toggleBtn.textContent = "CSV";
    toggleBtn.setAttribute("aria-pressed", "false");
    toggleBtn.addEventListener("click", () => {
      const open = tableWrap.hidden;
      tableWrap.hidden = !open;
      toggleBtn.setAttribute("aria-pressed", String(open));
    });
    controls.append(toggleBtn, copyButton(rawCode, words));

    const canvasWrap = box.appendChild(element("div", "bots-md-chart-canvas"));
    const canvas = canvasWrap.appendChild(document.createElement("canvas"));
    canvas.setAttribute("role", "img");
    canvas.setAttribute("aria-label", spec.title || langLabel);
    box.appendChild(tableWrap);

    void loadChartVendor()
      .then(() => {
        if (!box.isConnected) return;
        mountChart(box, canvas, spec);
      })
      .catch(() => {
        if (!box.isConnected) return;
        tableWrap.hidden = false;
        canvasWrap.hidden = true;
      });
  }

  function markNode(mark) {
    if (mark.mark === "rect") {
      const node = document.createElementNS(SVG_NS, "rect");
      node.setAttribute("x", mark.x);
      node.setAttribute("y", mark.y);
      node.setAttribute("width", mark.width);
      node.setAttribute("height", mark.height);
      if (mark.radius > 0) node.setAttribute("rx", mark.radius);
      node.setAttribute("class", mark.class);
      return node;
    }
    if (mark.mark === "polygon" || mark.mark === "polyline") {
      const node = document.createElementNS(SVG_NS, mark.mark);
      node.setAttribute("points", mark.points.map((point) => point.join(",")).join(" "));
      node.setAttribute("class", mark.class);
      return node;
    }
    if (mark.mark === "text") {
      const node = document.createElementNS(SVG_NS, "text");
      node.setAttribute("x", mark.x);
      node.setAttribute("y", mark.y);
      node.setAttribute("text-anchor", mark.anchor === "start" ? "start" : "middle");
      node.setAttribute("class", mark.class);
      node.textContent = mark.text;
      return node;
    }
    return null;
  }

  function diagramNode(drawing) {
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("viewBox", `0 0 ${drawing.width} ${drawing.height}`);
    svg.setAttribute("width", drawing.width);
    svg.setAttribute("height", drawing.height);
    svg.setAttribute("role", "img");
    svg.setAttribute("class", "mmd");
    for (const mark of drawing.marks) {
      const node = markNode(mark);
      if (node) svg.appendChild(node);
    }
    return svg;
  }

  function mermaidBlock(parent, token, words) {
    const code = token.content.endsWith("\n") ? token.content.slice(0, -1) : token.content;
    const chartSpec = parseMermaidChart(code);
    if (chartSpec) {
      chartBlock(parent, chartSpec, code, "mermaid", words);
      return;
    }
    const fallback = codeBlock(parent, token, words);
    void invokeCommand("render_mermaid", { source: code })
      .then((rendered) => {
        if (!fallback.isConnected || !rendered?.drawing?.marks?.length) return;
        const fig = element("figure", "bots-md-diagram");
        const bar = fig.appendChild(element("figcaption", "bots-md-codebar"));
        bar.appendChild(element("span", "bots-md-lang")).textContent = "mermaid";
        bar.appendChild(copyButton(code, words));
        const stage = fig.appendChild(element("div", "bots-md-diagram-stage"));
        stage.appendChild(diagramNode(rendered.drawing));
        fallback.replaceWith(fig);
      })
      .catch(() => {});
  }

  function fenceBlock(parent, token, words, opts) {
    const lang = token.type === "fence" ? languageOf(token.info).toLowerCase() : "";
    const code = token.content.endsWith("\n") ? token.content.slice(0, -1) : token.content;
    if (!opts?.streaming) {
      if (lang === "chart" || lang === "chartjs" || lang === "plot") {
        const spec = parseChartJson(code);
        if (spec) {
          chartBlock(parent, spec, code, lang, words);
          return;
        }
      } else if (lang === "mermaid") {
        mermaidBlock(parent, token, words);
        return;
      }
    }
    codeBlock(parent, token, words);
  }

  /* A GFM task box, drawn as written and never pressed: a bot's list is read here, not edited. The item's first words
   * carry it, as they do in the main window (`mdTaskMarked`). */
  function taskMarked(host, tokens) {
    const first = tokens[0];
    if (first === undefined || first.type !== "text" || !first.content.startsWith("[") || host.firstChild !== null) return tokens;
    const item = host.localName === "li"
      ? host
      : host.localName === "p" && host.parentElement?.localName === "li" && host === host.parentElement.firstElementChild
        ? host.parentElement
        : null;
    const task = item ? /^\[([ xX])\]\s+/.exec(first.content) : null;
    if (!task) return tokens;
    const box = element("input", "bots-md-task");
    box.type = "checkbox";
    box.checked = task[1] !== " ";
    box.disabled = true;
    item.classList.add("bots-md-has-task");
    host.appendChild(box);
    return [{ type: "text", content: first.content.slice(task[0].length) }, ...tokens.slice(1)];
  }

  /* One run of inline tokens, as nodes under `into`. Every opening token pushes once and its closing token pops once,
   * whether or not it made a node, so the two always meet. */
  function paintInline(into, tokens, words) {
    const open = [into];
    let here = into;
    const enter = (node) => {
      here = here.appendChild(node);
      open.push(here);
    };
    for (const token of tokens) {
      switch (token.type) {
        case "text":
          here.appendChild(document.createTextNode(token.content));
          break;
        case "code_inline":
          here.appendChild(element("code", "bots-md-inline")).textContent = token.content;
          break;
        case "softbreak":
        case "hardbreak":
          // A bot's line break is a line break, as it was when its words stood as typed.
          here.appendChild(document.createElement("br"));
          break;
        case "strong_open":
        case "em_open":
        case "s_open":
          enter(document.createElement(token.tag));
          break;
        case "link_open": {
          const href = safeHref(token.attrGet("href"));
          if (href === null) {
            // No link: the label stays as words.
            open.push(here);
            break;
          }
          const link = element("a", "bots-md-link");
          link.href = href;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          link.title = href;
          // A link pulled onto the window would take it to the address; only a press opens it (`openBotLink`).
          link.draggable = false;
          enter(link);
          break;
        }
        case "image": {
          const description = token.content.trim();
          const localPath = safeLocalImagePath(token.attrGet?.("src"));
          const fallbackText = document.createTextNode(`[${words.image}${description ? `: ${description}` : ""}]`);
          here.appendChild(fallbackText);
          if (localPath) {
            void invokeCommand("read_image_file", { path: localPath })
              .then((dataUrl) => {
                if (!fallbackText.isConnected || typeof dataUrl !== "string" || !dataUrl.startsWith("data:image/")) return;
                const img = element("img", "bots-md-image");
                img.src = dataUrl;
                img.alt = description || localPath;
                img.loading = "lazy";
                fallbackText.replaceWith(img);
              })
              .catch(() => {});
          }
          break;
        }
        case "html_inline":
          // A tag a bot wrote is the characters it is.
          here.appendChild(document.createTextNode(token.content));
          break;
        default:
          if (token.nesting === -1) {
            open.pop();
            here = open[open.length - 1];
          } else if (token.content) {
            here.appendChild(document.createTextNode(token.content));
          }
      }
    }
  }

  function paintBlocks(root, tokens, words, opts) {
    const open = [root];
    let here = root;
    const enter = (tag, className) => {
      here = here.appendChild(element(tag, className));
      open.push(here);
      return here;
    };
    for (const token of tokens) {
      switch (token.type) {
        case "inline":
          paintInline(here, taskMarked(here, token.children), words);
          break;
        case "paragraph_open":
          // A tight item's words are the item's own: no paragraph stands between them.
          if (token.hidden) open.push(here);
          else enter("p", "bots-md-p");
          break;
        case "heading_open": {
          // The window keeps one top-level heading of its own (`h1`, for a screen reader): a bot's `#` is the second
          // level, and none goes past the sixth.
          const level = Math.min(6, Number(token.tag.slice(1)) + 1);
          enter(`h${level}`, "bots-md-h");
          break;
        }
        case "blockquote_open":
          enter("blockquote", "bots-md-quote");
          break;
        case "bullet_list_open":
          enter("ul", "bots-md-list");
          break;
        case "ordered_list_open": {
          const list = enter("ol", "bots-md-list");
          const start = token.attrGet("start");
          if (start !== null) list.start = Number(start);
          break;
        }
        case "list_item_open":
          enter("li");
          break;
        case "table_open": {
          // A wide table scrolls inside its own box instead of pushing the bubble sideways.
          const scroller = here.appendChild(element("div", "bots-md-table-wrap"));
          scroller.tabIndex = 0;
          here = scroller.appendChild(element("table", "bots-md-table"));
          open.push(here);
          break;
        }
        case "thead_open":
          enter("thead");
          break;
        case "tbody_open":
          enter("tbody");
          break;
        case "tr_open":
          enter("tr");
          break;
        case "th_open":
        case "td_open": {
          const cell = enter(token.tag);
          // The colons of a GFM separator row say a column's alignment.
          const align = /text-align:\s*(left|center|right)/.exec(token.attrGet("style") ?? "");
          if (align) cell.style.textAlign = align[1];
          break;
        }
        case "fence":
        case "code_block":
          fenceBlock(here, token, words, opts);
          break;
        case "hr":
          here.appendChild(element("hr", "bots-md-hr"));
          break;
        case "html_block":
          // A bot's markup is words, not a document: it stands as the text it is.
          here.appendChild(element("p", "bots-md-p bots-md-raw")).textContent = token.content.trimEnd();
          break;
        default:
          if (token.nesting === -1) {
            open.pop();
            here = open[open.length - 1];
          }
      }
    }
  }

  function release(root) {
    if (!root || typeof root.querySelectorAll !== "function") return;
    for (const box of root.querySelectorAll(".bots-md-chart")) {
      const chart = activeCharts.get(box);
      if (chart) {
        chart.destroy();
        activeCharts.delete(box);
      }
      mountedChartHosts.delete(box);
    }
  }

  function refreshTheme() {
    for (const box of [...mountedChartHosts]) {
      if (!box.isConnected) {
        const chart = activeCharts.get(box);
        if (chart) chart.destroy();
        activeCharts.delete(box);
        mountedChartHosts.delete(box);
        continue;
      }
      if (box._chartSpec && box._chartCanvas) {
        mountChart(box, box._chartCanvas, box._chartSpec);
      }
    }
  }

  /* Draws `text` under `host`, replacing what stood there. `words` is the person's language for what the drawing
   * itself says: `copy`, `copied` and `image`. A page that did not load the reader shows the text as it came. */
  function render(host, text, words, opts = null) {
    release(host);
    host.replaceChildren();
    if (typeof window.MDIT?.parse !== "function") {
      host.textContent = text ?? "";
      return;
    }
    paintBlocks(host, window.MDIT.parse(String(text ?? "")), words, opts);
  }

  return {
    render,
    release,
    refreshTheme,
    setInvoker(getter) {
      invokerGetter = getter;
    },
  };
})();
