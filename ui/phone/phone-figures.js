/* The same figures in live answers, history, team replies and PC work.
 * A fence is data. An SVG is displayed only as an inert, offline image. */
self.phoneFigures = (() => {
  "use strict";
  const { parseChartJson, parseMermaidChart, buildChartConfig, readChartTheme, buildDataTable } = self.AnswerCharts;
  const VISUAL = /^(?:chart(?:js)?|plot|mermaid)$/i;
  const DIAGRAM = /^(?:(?:flowchart|graph)\s+(?:TD|TB|LR|RL|BT)\b|(?:sequenceDiagram|stateDiagram(?:-v2)?|classDiagram|erDiagram)\b)/i;

  // Let Chart.js size itself only in a connected view. Switching a thread,
  // folding a view or replacing a preview releases its canvas and listeners.
  class AnswerPlot extends HTMLElement {
    connectedCallback() {
      this.theme = new MutationObserver(() => this.paint());
      this.theme.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
      this.paint();
    }

    disconnectedCallback() {
      this.theme.disconnect();
      this.chart?.destroy();
      this.chart = null;
      this.ticket = null;
    }

    async paint() {
      const ticket = this.ticket = {};
      const theme = readChartTheme(this);
      try {
        if (this.spec) {
          this.chart?.destroy();
          const config = buildChartConfig(this.spec, theme);
          const { options, data } = config;
          if (options.scales?.x) {
            options.scales.x.grid = { display: false };
            options.scales.x.ticks = { ...options.scales.x.ticks, maxRotation: 0, maxTicksLimit: 6 };
            options.scales.y.ticks = { ...options.scales.y.ticks, maxTicksLimit: 6 };
          }
          options.plugins.legend.labels.usePointStyle = true;
          options.plugins.legend.labels.pointStyle = "circle";
          for (const set of data.datasets) {
            const type = set.type || config.type;
            if (type === "bar") Object.assign(set, { borderRadius: 5, borderWidth: 0, maxBarThickness: 36 });
            if (type === "line") Object.assign(set, {
              pointRadius: set.data.length > 16 ? 0 : 3, pointHitRadius: 12, pointBackgroundColor: theme.surface,
              borderWidth: 2.5, borderJoinStyle: "round",
              ...(set.fill ? { cubicInterpolationMode: "monotone" } : {}),
            });
          }
          this.chart = new self.ZCHART.Chart(this.firstChild, config);
          return;
        }
        const svg = await self.drawMermaid(this.code, {
          bg: theme.surface, fg: theme.ink, line: theme.palette[0], accent: theme.palette[0],
          surface: getComputedStyle(this).getPropertyValue("--work-code").trim(),
          muted: theme.mist, border: theme.mist, transparent: true, font: "system-ui", padding: 12,
        });
        if (this.ticket !== ticket) return;
        if (!/<text\b/.test(svg) || /<(?:script|image|foreignObject|a)\b|@import/i.test(svg)) throw new Error();
        const img = this.firstChild;
        img.onerror = () => { if (this.ticket === ticket) this.fallback(); };
        img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
      } catch {
        if (this.ticket === ticket) this.fallback();
      }
    }
  }
  customElements.define("answer-plot", AnswerPlot);

  // Older transcripts may contain a box-drawing sketch with no data points.
  // Trace only its original strokes and labels. Never derive a time, value
  // or trend from a character's position.
  function sketch(code) {
    const lines = code.trimEnd().split("\n");
    if (lines.length < 5 || lines.length > 32 || lines.some(line => line.length > 100)) return null;
    const footer = lines.pop();
    const axis = /^(\s*)[└╰]([─━]{5,})\s*$/.exec(lines.pop());
    if (!axis || !footer.trim() || !/[╭┌┐╮╯┘╰└]/.test(code)) return null;
    const rows = lines.map(line => /^\s*([−+-]?\d[\d,.]*%?)\s*[┤┼│┃]([ ─│┌┐└┘╭╮╰╯●•]*)$/.exec(line));
    if (!rows.every(row => row && row[2].trimEnd().length <= axis[2].length + 1)) return null;
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    function mark(tag, attrs, text) {
      const child = document.createElementNS(svg.namespaceURI, tag);
      for (const [key, value] of Object.entries(attrs)) child.setAttribute(key, value);
      if (text) child.textContent = text;
      svg.append(child);
    }
    const left = 12 + Math.max(...rows.map(row => row[1].length)) * 8;
    const width = 360 - left;
    const dx = width / axis[2].length;
    const dy = 23;
    svg.setAttribute("viewBox", `0 0 370 ${dy * rows.length + 32}`);
    // Each stroke meets the next at the cell boundary, including corners.
    const strokes = { "─":"lr", "│":"ud", "┌":"rd", "╭":"rd", "┐":"ld", "╮":"ld",
      "└":"ru", "╰":"ru", "┘":"lu", "╯":"lu", "●":"r", "•":"r" };
    const step = { l:[-dx/2,0], r:[dx/2,0], u:[0,-dy/2], d:[0,dy/2] };
    let path = "";
    rows.forEach(([, label, line], index) => {
      const y = 12 + index * dy;
      mark("text", { x:left-10, y:y+4, "text-anchor":"end" }, label);
      mark("path", { d:`M${left} ${y}h${width}`, class:"grid" });
      [...line].forEach((c, i) => {
        const x = left + (i+.5)*dx;
        if (c === "●" || c === "•") mark("circle", { cx:x, cy:y, r:5 });
        for (const edge of strokes[c] || "") path += `M${x} ${y}l${step[edge]}`;
      });
    });
    mark("path", { d:path, class:"trace" });
    const labels = footer.trim().split(/\s{2,}/);
    labels.forEach((label, i) => mark("text", {
      x:left + width * i / Math.max(1, labels.length-1), y:rows.length * dy + 18,
      "text-anchor":!i ? "start" : i === labels.length-1 ? "end" : "middle",
    }, label));
    return svg;
  }

  // Export just the visible plot and its heading. Render in the current
  // theme and font, so local scripts are legible without a font download.
  async function snapshot(plot, title) {
    const theme = readChartTheme(plot);
    let picture = plot.firstChild;
    if (plot instanceof SVGSVGElement) {
      const svg = plot.cloneNode(true);
      const marks = svg.querySelectorAll("*");
      plot.querySelectorAll("*").forEach((mark, i) => {
        const style = getComputedStyle(mark);
        for (const prop of ["stroke", "stroke-width", "stroke-linecap", "stroke-dasharray", "fill", "font-size", "font-family"]) {
          marks[i].setAttribute(prop, style.getPropertyValue(prop));
        }
      });
      svg.setAttribute("width", svg.viewBox.baseVal.width);
      svg.setAttribute("height", svg.viewBox.baseVal.height);
      picture = new Image();
      picture.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(new XMLSerializer().serializeToString(svg))}`;
    }
    if (picture instanceof HTMLImageElement) await picture.decode();
    const w = picture.naturalWidth || picture.width;
    const h = picture.naturalHeight || picture.height;
    if (!w || !h) throw new Error();
    const canvas = document.createElement("canvas");
    const scale = Math.min(1140/w, 1500/h);
    canvas.width = 1260;
    canvas.height = Math.ceil(h*scale) + 196;
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = theme.surface;
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.fillStyle = theme.ink;
    ctx.font = "600 46px system-ui";
    ctx.fillText(title, 60, 86, 1140);
    ctx.drawImage(picture, (canvas.width - w*scale)/2, 136, w*scale, h*scale);
    return canvas.toDataURL("image/jpeg", .9).split(",")[1];
  }

  return function figure(block, open, raw, { node, button, t, device }) {
    const lang = block.lang.toLowerCase();
    const interactive = lang === "comparison" && self.phoneComparison;
    if (open && !block.closed && (interactive || VISUAL.test(lang))) return node("aside", "work-drawing", t("figure.drawing"));
    if (!block.closed || block.text.length > 48000) return null;
    const code = block.text.trim();
    if (interactive) return interactive(code, { node, button, t });
    const mermaid = lang === "mermaid";
    const trace = block.bars === null && sketch(block.text);
    const spec = block.bars || (mermaid ? parseMermaidChart(code) : VISUAL.test(lang) && parseChartJson(code));
    if (!spec && !trace) {
      // Bound the layout work. Leave unknown dialects and style directives intact as code.
      if (!mermaid || code.length > 4000 || !DIAGRAM.test(code) ||
          code.split(/\n|;|-->|->>|==>/).length > 100 ||
          /(?:^|[\n;])\s*(?:click|classDef|style|linkStyle|%%\{)|[<>]script|javascript:|@import|url\s*\(/i.test(code)) return null;
    }
    const kind = spec ? "chart" : trace ? "trace" : "diagram";
    const title = spec?.title || t(`figure.${kind}`);
    const plot = trace || node("answer-plot", "", node(spec ? "canvas" : "img"));
    const head = node("figcaption", "", node("strong", "", title));
    const card = node("figure", "work-figure", head, plot);
    card.dataset.kind = kind;
    plot.setAttribute("role", "img");
    plot.setAttribute("aria-label", title);
    if (!trace) {
      plot.fallback = () => card.replaceWith(raw);
      if (spec) {
        plot.spec = spec;
        const table = buildDataTable(spec);
        if (spec.datasets.length > 2) table.className = "work-md-wide";
        const wrap = node("div", "work-md-table", table);
        wrap.tabIndex = 0;
        wrap.hidden = !block.bars;
        const toggle = button("work-plot-action", t("figure.table"), () => {
          wrap.hidden = !wrap.hidden;
          toggle.setAttribute("aria-expanded", String(!wrap.hidden));
        });
        toggle.setAttribute("aria-expanded", String(!wrap.hidden));
        head.append(toggle);
        card.append(wrap);
      } else {
        plot.code = code;
        plot.firstChild.alt = title;
        const toggle = button("work-plot-action", t("figure.larger"), () => {
          const large = plot.classList.toggle("work-plot-large");
          toggle.textContent = t(large ? "figure.fit" : "figure.larger");
          toggle.setAttribute("aria-pressed", String(large));
        });
        toggle.setAttribute("aria-pressed", "false");
        head.append(toggle);
      }
    }
    const source = node("details", "work-plot-source", node("summary", "", t("figure.source")), raw);
    card.append(source);
    if (device) {
      const status = node("small", "work-sub");
      status.setAttribute("role", "status");
      const pdf = button("work-plot-action work-plot-pdf", "PDF", async (event) => {
        if (!event.isTrusted || pdf.disabled) return;
        pdf.disabled = true;
        status.textContent = "";
        try {
          const jpeg = await snapshot(plot, title);
          if (!card.isConnected) return;
          const reply = await device("previewFigure", { jpeg });
          if (reply.status !== 200) throw new Error();
        } catch {
          status.textContent = t("figure.pdfFailed");
        } finally {
          pdf.disabled = false;
        }
      });
      card.append(pdf, status);
    }
    return card;
  };
})();
