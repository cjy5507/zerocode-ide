/* Shared by bot rooms and the offline phone page. Only data crosses from an
 * answer into Chart.js. Options, plugins, colors and callbacks belong to us. */
self.AnswerCharts = (() => {
  "use strict";
  const CHART_TYPES = new Set(["line", "bar", "pie", "doughnut", "radar", "scatter"]);
  // Bound both the chart and its accessible table. Larger replies stay as
  // source so the last points never silently disappear.
  const chartLimits = Object.freeze({ series: 12, points: 120, title: 120, label: 80, axis: 60 });

  /* Reads live Geist theme colors from `ui/tokens.css` so charts follow dark and light themes with zero hex literals. */
  function readChartTheme(root = document.documentElement) {
    const style = getComputedStyle(root);
    const tok = (name) => style.getPropertyValue(name).trim();
    const ink = tok("--ink-chalk") || "currentColor";
    const mist = tok("--ink-mist") || ink;
    const grid = tok("--edge-rule") || mist;
    const surface = tok("--surface-deck") || "transparent";
    const palette = [
      tok("--blue-900") || tok("--signal-you-ink"),
      tok("--signal-ready"),
      tok("--signal-wait"),
      tok("--signal-done"),
      tok("--signal-halt-ink"),
      tok("--ink-chalk"),
    ].filter(Boolean);
    const font = { size: parseFloat(tok("--text-xs")), family: tok("--font-ui") };
    return { ink, mist, grid, surface, font, palette: palette.length ? palette : [ink] };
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

  function sanitizeDatum(value, type) {
    if (typeof value === "number" && Number.isFinite(value)) return value;
    if (value === null) return null;
    if (type === "scatter" && value && typeof value === "object") {
      const x = Number(value.x);
      const y = Number(value.y);
      if (Number.isFinite(x) && Number.isFinite(y)) return { x, y };
    }
    if (typeof value !== "string" || !value.trim()) return null;
    const num = Number(value);
    return Number.isFinite(num) ? num : null;
  }

  /* Normalizes either Chart.js `{ type, data: { labels, datasets }, options }` or simplified
   * `{ type, title, labels, series: [{ name, data|values }] }` into a pure-data Chart.js spec. */
  function parseChartJson(raw) {
    try {
      return chartSpec(JSON.parse(raw));
    } catch {
      return null;
    }
  }

  function chartSpec(parsed) {
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const rawType = String(parsed.type || "line").trim().toLowerCase();
    const type = rawType === "area" ? "line" : rawType;
    if (!CHART_TYPES.has(type)) return null;

    const srcData = parsed.data && typeof parsed.data === "object" ? parsed.data : parsed;
    const rawLabels = Array.isArray(srcData.labels) ? srcData.labels
      : Array.isArray(parsed.labels) ? parsed.labels
      : Array.isArray(parsed.x) ? parsed.x : [];
    if (rawLabels.length > chartLimits.points) return null;
    const labels = rawLabels.map((v) => String(v ?? "").slice(0, chartLimits.label));

    const rawSets = Array.isArray(srcData.datasets) ? srcData.datasets
      : Array.isArray(parsed.datasets) ? parsed.datasets
      : Array.isArray(parsed.series) ? parsed.series : null;
    if (!rawSets?.length || rawSets.length > chartLimits.series) return null;

    const datasets = [];
    for (const ds of rawSets) {
      if (!ds || typeof ds !== "object") continue;
      const arr = Array.isArray(ds.data) ? ds.data : Array.isArray(ds.values) ? ds.values : null;
      if (!arr || !arr.length) continue;
      const dsType = typeof ds.type === "string" && CHART_TYPES.has(ds.type.toLowerCase()) ? ds.type.toLowerCase() : undefined;
      if (arr.length > chartLimits.points) return null;
      const data = arr.map((v) => sanitizeDatum(v, dsType || type));
      if (!data.some((v) => v !== null)) continue;
      datasets.push({
        label: String(ds.label ?? ds.name ?? `#${datasets.length + 1}`).slice(0, chartLimits.label),
        data,
        ...(dsType ? { type: dsType } : {}),
        ...(ds.yAxisID === "y1" ? { yAxisID: ds.yAxisID } : {}),
        fill: Boolean(ds.fill || rawType === "area"),
        tension: Number.isFinite(ds.tension) ? Math.min(1, Math.max(0, ds.tension)) : 0,
      });
    }
    if (!datasets.length) return null;

    const titleText = typeof parsed.title === "string" ? parsed.title.trim()
      : typeof parsed.options?.plugins?.title?.text === "string" ? parsed.options.plugins.title.text.trim()
      : "";
    const scales = parsed.options?.scales ?? parsed.scales ?? {};
    const axisTitle = (axis) => {
      const title = axis?.title?.text ?? axis?.title;
      return typeof title === "string" ? title.slice(0, chartLimits.axis) : "";
    };
    const count = Math.max(labels.length, ...datasets.map((ds) => ds.data.length));
    return {
      type,
      title: titleText.slice(0, chartLimits.title),
      labels: Array.from({ length: count }, (_, i) => labels[i] ?? String(i + 1)),
      datasets,
      stacked: Boolean(parsed.stacked || scales.x?.stacked || scales.y?.stacked),
      dualAxis: datasets.some((d) => d.yAxisID === "y1") || Boolean(scales.y1),
      yTitle: axisTitle(scales.y),
      y1Title: axisTitle(scales.y1),
    };
  }

  // A printed value and its bar must form a pair. Never invent values
  // from the lengths of the glyph runs or compare rows with different units.
  function parseTextBars(code) {
    const rows = code.split("\n").map(line => line.trim()).filter(Boolean);
    if (rows.length < 4 || rows.length % 2 || rows.length > 2 * chartLimits.points) return null;
    const labels = [];
    const data = [];
    let unit;
    for (let i = 0; i < rows.length; i += 2) {
      if (rows[i].length > chartLimits.label + chartLimits.axis || !/^[█▉▊▋▌▍▎▏▓■]+$/u.test(rows[i + 1])) return null;
      const match = /^(.+?)\s+(\d+(?:\.\d+)?)\s*([\p{L}%₩$€¥/]{0,12})$/u.exec(rows[i]);
      if (!match || match[1].length > chartLimits.label || !Number.isFinite(Number(match[2]))) return null;
      if (unit !== undefined && match[3] !== unit) return null;
      unit = match[3];
      labels.push(match[1]);
      data.push(Number(match[2]));
    }
    return chartSpec({ type: "bar", labels, series: [{ name: unit, data }] });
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
      let title = head.replace(/^pie\b(?:\s+showData)?(?:\s+title\b)?/i, "").trim().replace(/^["']|["']$/g, "");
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
      return chartSpec({ type: "pie", title, labels, datasets: [{ label: title || undefined, data: values }] });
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
          datasets.push({ label: sm[2], type: sm[1].toLowerCase(), data: parseBracketList(sm[3]) });
        }
      }
      const type = datasets.every((d) => d.type === "bar") ? "bar" : "line";
      return chartSpec({ type, title, labels, datasets, scales: { y: { title: yTitle } } });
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

    const { font } = theme;
    const grid = { color: theme.grid };
    const ticks = { color: theme.mist, font };
    const axis = (position, text) => ({
      position, ticks,
      stacked: spec.stacked && position !== "right",
      grid: position === "right" ? { drawOnChartArea: false } : grid,
      ...(text && { title: { ...ticks, display: true, text } }),
    });
    const scales = radial ? undefined : spec.type === "radar"
      ? { r: { grid, angleLines: grid, pointLabels: { color: theme.ink, font }, ticks: { ...ticks, backdropColor: "transparent" } } }
      : {
          x: { stacked: spec.stacked, ticks, grid },
          y: axis("left", spec.yTitle),
          ...(spec.dualAxis && { y1: axis("right", spec.y1Title) }),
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
            labels: { color: theme.ink, boxWidth: font.size, padding: font.size, font },
          },
          title: { display: false },
          tooltip: { enabled: true },
        },
        ...(scales ? { scales } : {}),
      },
    };
  }

  function buildDataTable(spec) {
    const table = document.createElement("table");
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
    return table;
  }

  return { parseChartJson, parseMermaidChart, parseTextBars, buildChartConfig, readChartTheme, buildDataTable };
})();
