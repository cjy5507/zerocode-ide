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
  const { parseChartJson, parseMermaidChart, buildChartConfig, readChartTheme, buildDataTable } = window.AnswerCharts;
  const activeCharts = new WeakMap();
  const mountedChartHosts = new Set();
  let chartVendorPromise = null;
  let invokeCommand;

  function element(tag, className) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    return node;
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

  /* Only a relative project path. The PC checks the resolved path and type. */
  function safeLocalImagePath(raw) {
    let path;
    try {
      path = decodeURIComponent(String(raw ?? "").split(/[?#]/, 1)[0]).trim();
    } catch {
      return null;
    }
    if (!path || path.startsWith("/") || /[:\\\u0000-\u001f]/.test(path) || path.split("/").includes("..")) return null;
    return path;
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
    const tableWrap = element("div", "bots-md-table-wrap bots-md-chart-table");
    tableWrap.hidden = true;
    tableWrap.appendChild(buildDataTable(spec)).className = "bots-md-table";
    const toggleBtn = element("button", "bots-md-copy");
    toggleBtn.type = "button";
    toggleBtn.textContent = words.table;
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
        toggleBtn.hidden = true;
        canvasWrap.hidden = true;
      });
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
              .then((image) => {
                if (!fallbackText.isConnected || !image?.mime?.startsWith("image/") || !image.data) return;
                const img = element("img", "bots-md-image");
                img.src = imageFileSource(image);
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
    setInvoker(invoke) {
      invokeCommand = invoke;
    },
  };
})();
