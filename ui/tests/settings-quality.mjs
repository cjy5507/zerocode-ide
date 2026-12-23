import { mkdir, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { frameBudgetHolds, machineIsLoudNow, onHostedRunner } from "./machine-load.mjs";

export const SETTINGS_QUALITY_SPEC = Object.freeze({
  viewport: Object.freeze({ width: 720, height: 480 }),
  locales: Object.freeze(["ko", "en", "ja", "zh", "es"]),
  themes: Object.freeze(["dark", "light"]),
  wcagTags: Object.freeze(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]),
  performance: Object.freeze({
    warmups: 3,
    samples: 15,
    budgetsMs: Object.freeze({
      open: 300,
      search: 150,
      pane_switch: 150,
      snapshot_apply: 250,
    }),
  }),
});

const INTERACTIVE_SELECTOR = [
  "button",
  "input",
  "select",
  "textarea",
  "a[href]",
  "[role='button']",
  "[role='tab']",
  "[role='switch']",
  "[role='checkbox']",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

export async function settingsPaneIds(page) {
  return page.locator(".settings-rail-item[data-pane]:visible").evaluateAll((items) =>
    [...new Set(items.map((item) => item.dataset.pane).filter(Boolean))]);
}

export async function setQualityTheme(page, theme) {
  await page.evaluate((code) => setTheme(code), theme);
  await settleSwitch(page, { theme });
}

export async function setQualityLocale(page, locale) {
  await page.evaluate((code) => setLocale(code, { refresh: false, persist: false }), locale);
  await settleSwitch(page, { locale });
}

export async function setQualityViewport(page, size) {
  await page.setViewportSize(size);
  await settleViewport(page, size);
}

/* A theme or a language switch, ready to be measured: the root says the theme
 * or the language asked for, and what the switch changed is settled
 * (`settleChange`). */
export async function settleSwitch(page, { theme, locale } = {}) {
  const took = await page.evaluate(({ theme, locale }) => {
    const root = document.documentElement;
    const wanted = theme === "light" ? "light" : theme === "dark" ? null : undefined;
    const found = { theme: root.dataset.theme ?? null, lang: root.lang };
    const themed = wanted === undefined || found.theme === wanted;
    const spoken = locale === undefined || locale === "system" || found.lang === locale;
    return { ok: themed && spoken, found };
  }, { theme, locale });
  if (!took.ok) {
    throw new Error(`settings switch did not take: ${JSON.stringify({ asked: { theme, locale }, found: took.found })}`);
  }
  await settleChange(page, "settings switch");
}

/* A resize, ready to be measured: the page says the size asked for, and what
 * the resize changed is settled (`settleChange`). Playwright answers once
 * Chromium holds the new metrics; the page may take them at its next frame,
 * so the size is looked for frame by frame — counted in the page's own
 * frames, which a busy machine slows but cannot run out. */
export async function settleViewport(page, { width, height }) {
  const took = await page.evaluate(async ({ width, height, frames }) => {
    for (let frame = 0; ; frame += 1) {
      const found = { width: innerWidth, height: innerHeight };
      if (found.width === width && found.height === height) return { ok: true, found };
      if (frame === frames) return { ok: false, found };
      await new Promise((done) => requestAnimationFrame(done));
    }
  }, { width, height, frames: RESIZE_FRAMES });
  if (!took.ok) {
    throw new Error(`viewport did not take: ${JSON.stringify({ asked: { width, height }, found: took.found })}`);
  }
  await settleChange(page, "viewport");
}

/* A resize lands at the page's next frame or so; this many frames later and
 * still the old size, it did not take. */
const RESIZE_FRAMES = 60;

/* What a change set, as every element computes it. The transitions it starts
 * (`--motion-fast` on hundreds of rules for a theme) are carried to their
 * end, the way Playwright's `animations: "disabled"` carries a finite
 * animation to its end before a picture, rather than waited out against a
 * clock. Then one rendering opportunity passes, so work the change left for
 * the next frame lands, and anything that started there is carried to its end
 * too. Nothing here races a fixed deadline: on a busy machine frames come
 * seconds apart, and `settlePaint`'s five seconds ran out twice in the
 * 「모델 받기」 check of `settings.mjs` (2026-11-13 and 11-14, load 20+) —
 * once after a resize with the next frame not yet come, once with a theme's
 * colour transitions still `running`. What reads the page next — axe, a
 * contrast table, a measured box — reads computed styles and layout, which
 * the page gives on demand. An animation that will not finish still fails,
 * with what was found. */
async function settleChange(page, what) {
  const finishAnimations = () => page.evaluate(() => {
    const finite = (animation) => animation.effect?.getTiming().iterations !== Infinity;
    const moving = (animation) => animation.pending || !["finished", "idle"].includes(animation.playState);
    // Reading the animations flushes style, which starts the transitions the
    // change set; each finite one is carried to its end.
    for (const animation of document.getAnimations({ subtree: true })) {
      if (!finite(animation) || !moving(animation)) continue;
      try {
        animation.finish();
      } catch {
        // One that cannot be finished is left running and reported below.
      }
    }
    return document.getAnimations({ subtree: true })
      .filter((animation) => finite(animation) && moving(animation))
      .slice(0, 24)
      .map((animation) => ({
        target: animation.effect?.target?.id ?? animation.effect?.target?.tagName,
        name: animation.animationName ?? animation.transitionProperty,
        state: animation.playState,
        pending: animation.pending,
      }));
  });
  await finishAnimations();
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const running = await finishAnimations();
  if (running.length > 0) {
    throw new Error(`${what} did not settle: ${JSON.stringify(running)}`);
  }
}

export async function axeViolations(page, AxeBuilder, include) {
  const answer = await new AxeBuilder({ page })
    .include(include)
    .withTags([...SETTINGS_QUALITY_SPEC.wcagTags])
    .analyze();
  return answer.violations.map(({ id, impact, help, nodes }) => ({
    id,
    impact,
    help,
    nodes: nodes.map(({ target, failureSummary }) => ({ target, failureSummary })),
  }));
}

/* The contrast of every text under `include`, as axe's own `color-contrast`
 * rule measures it (the backgrounds composited, disabled or undisplayed
 * elements skipped, scroll-clipped controls brought into view): one row per
 * text node with its ink, its ground and their ratio.
 * `verdict` is axe's — `fail` under WCAG AA, `unknown` where axe could not
 * tell the ground (an image, a gradient, text over text); a caller that holds
 * a line of its own (t-6277 D10: 4.5:1 for every text, large or not) reads
 * `ratio`. One script for every surface that is asked this. */
export async function contrastTable(page, AxeBuilder, include) {
  const analyze = (scope) => new AxeBuilder({ page }).include(scope).withRules(["color-contrast"]).analyze();
  const findings = (answer) => [["pass", answer.passes], ["fail", answer.violations], ["unknown", answer.incomplete]]
    .flatMap(([verdict, found]) => found.flatMap((rule) => rule.nodes.map((node) => ({ verdict, node }))));
  const answer = await analyze(include);
  const rows = [];
  for (let { verdict, node } of findings(answer)) {
    // axe returns a pass with only messageKey:hidden for controls below a
    // scroll pane's edge. Their value or placeholder still needs measuring:
    // bring them into view and ask axe again, keeping its actual verdict.
    // A retry with no measurement remains a null ratio and fails the caller.
    if (verdict === "pass" && [...node.any, ...node.all, ...node.none]
      .some((check) => check.data?.messageKey === "hidden")) {
      const target = node.target.join(" ");
      const control = page.locator(target);
      const hiddenBy = await control.evaluate((element) => {
        for (let current = element; current; current = current.parentElement) {
          if (getComputedStyle(current).display === "none") {
            return current.id ? `#${current.id}` : current.tagName.toLowerCase();
          }
        }
        return null;
      });
      if (hiddenBy !== null) {
        rows.push({ verdict: "hidden", target, text: "", fg: null, bg: null,
          ratio: null, size: null, why: `display:none at ${hiddenBy}` });
        console.info(`contrast: skipped hidden ${target} (display:none at ${hiddenBy})`);
        continue;
      }
      const scroll = await control.evaluateHandle((element) => {
        const saved = [];
        for (let at = element; at; at = at.parentElement) {
          saved.push({ element: at, top: at.scrollTop, left: at.scrollLeft });
        }
        return saved;
      });
      try {
        await control.scrollIntoViewIfNeeded();
        await settlePaint(page);
        const measured = findings(await analyze(target))
          .find((one) => one.node.target.join(" ") === target);
        if (measured) ({ verdict, node } = measured);
      } catch (error) {
        const ancestors = await control.evaluate((element) => {
          const states = [];
          for (let current = element; current && states.length < 16; current = current.parentElement) {
            states.push({ tag: current.tagName, id: current.id, hidden: current.hidden,
              open: current.tagName === "DETAILS" ? current.open : null,
              display: getComputedStyle(current).display });
          }
          return states;
        }).catch(() => []);
        throw new Error(`contrast target ${target}: ${JSON.stringify(ancestors)}; ${String(error)}`);
      } finally {
        await scroll.evaluate((saved) => {
          for (const { element, top, left } of saved) element.scrollTo({ top, left, behavior: "instant" });
        });
        await scroll.dispose();
        await settlePaint(page);
      }
    }
    const checks = [...node.any, ...node.all, ...node.none];
    const data = checks
      .map((check) => check.data)
      .find((one) => one && (one.contrastRatio !== undefined || one.fgColor !== undefined)) ?? {};
    rows.push({
      verdict,
      target: node.target.join(" "),
      text: String(node.html ?? "").replace(/<[^>]+>/g, "").trim().slice(0, 48),
      fg: data.fgColor ?? null,
      bg: data.bgColor ?? null,
      ratio: typeof data.contrastRatio === "number" ? Math.round(data.contrastRatio * 100) / 100 : null,
      size: data.fontSize ?? null,
      // Why axe could not tell, when it could not.
      why: verdict === "unknown" ? checks.map((check) => check.message).filter(Boolean).join(" ") : null,
    });
  }
  // Where axe could not tell the ground — a text on an overlay with a table
  // behind it, a select's arrow image, a pill a neighbour grazes — the ground
  // is read from the text's own ancestors: their backgrounds composited up
  // to the first opaque one, and the ink over that (`verdict: "computed"`).
  // What lies behind an opaque ancestor cannot change what is seen.
  const unknown = rows.filter((row) => row.verdict === "unknown");
  if (unknown.length > 0) {
    const measured = await page.evaluate((targets) => {
      const channels = (colour) => {
        const rgb = colour.match(/^rgba?\(([^)]+)\)$/);
        if (rgb) {
          const [r, g, b, a = 1] = rgb[1].split(/[\s,/]+/).filter(Boolean).map(Number);
          return [r / 255, g / 255, b / 255, a];
        }
        const srgb = colour.match(/^color\(srgb ([^)]+)\)$/);
        if (srgb) {
          const [r, g, b, a = 1] = srgb[1].split(/[\s/]+/).filter(Boolean).map(Number);
          return [r, g, b, a];
        }
        return null;
      };
      const over = (top, under) => {
        const a = top[3] + under[3] * (1 - top[3]);
        if (a === 0) return [0, 0, 0, 0];
        return [0, 1, 2].map((at) => (top[at] * top[3] + under[at] * under[3] * (1 - top[3])) / a).concat(a);
      };
      const luminance = ([r, g, b]) => [r, g, b]
        .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
        .reduce((sum, c, at) => sum + c * [0.2126, 0.7152, 0.0722][at], 0);
      return targets.map((target) => {
        const node = document.querySelector(target);
        if (!node) return null;
        const layers = [];
        for (let at = node; at; at = at.parentElement) {
          const colour = channels(getComputedStyle(at).backgroundColor);
          if (colour && colour[3] > 0) layers.push(colour);
          if (colour && colour[3] >= 1) break;
        }
        let ground = [1, 1, 1, 1];
        for (const layer of layers.reverse()) ground = over(layer, ground);
        const ink = over(channels(getComputedStyle(node).color) ?? [0, 0, 0, 1], ground);
        const [hi, lo] = [luminance(ink), luminance(ground)].sort((a, b) => b - a);
        const colour = channels => `rgb(${channels.slice(0, 3).map(channel => Math.round(channel * 255)).join(", ")})`;
        return { ratio: Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100, fg: colour(ink), bg: colour(ground) };
      });
    }, unknown.map((row) => row.target));
    unknown.forEach((row, at) => {
      if (measured[at] === null) return;
      row.verdict = "computed";
      Object.assign(row, measured[at]);
    });
  }
  return rows;
}

export async function inspectSettingsLayout(page) {
  return page.evaluate((interactiveSelector) => {
    const visible = (node) => {
      const style = getComputedStyle(node);
      return !node.hidden
        && style.display !== "none"
        && style.visibility !== "hidden"
        && node.getClientRects().length > 0;
    };
    const labelledBy = (node) => (node.getAttribute("aria-labelledby") ?? "")
      .split(/\s+/)
      .filter(Boolean)
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ");
    const accessibleName = (node) => {
      const own = node.getAttribute("aria-label") ?? "";
      const labelled = labelledBy(node);
      const explicit = node.id
        ? document.querySelector(`label[for="${CSS.escape(node.id)}"]`)?.textContent ?? ""
        : "";
      const wrapping = node.closest("label")?.textContent ?? "";
      const text = node.textContent ?? "";
      const fallback = node.getAttribute("alt")
        ?? node.getAttribute("title")
        ?? node.dataset.tip
        ?? node.getAttribute("placeholder")
        ?? "";
      return [own, labelled, explicit, wrapping, text, fallback]
        .find((value) => value.trim() !== "")?.trim() ?? "";
    };
    const describe = (node) => {
      const id = node.id ? `#${node.id}` : "";
      const role = node.getAttribute("role");
      return `${node.tagName.toLowerCase()}${id}${role ? `[role=${role}]` : ""}`;
    };
    const roots = [
      document.getElementById("settings-view"),
      document.querySelector(".settings-rail"),
      document.querySelector(".settings-frame"),
      document.querySelector(".settings-pane:not([hidden])"),
    ].filter(Boolean);
    const overflowing = roots
      .filter((node) => node.scrollWidth > node.clientWidth + 1)
      .map((node) => ({
        node: describe(node),
        clientWidth: node.clientWidth,
        scrollWidth: node.scrollWidth,
      }));
    const pane = document.querySelector(".settings-pane:not([hidden])");
    const paneBounds = pane?.getBoundingClientRect();
    const overflowSources = overflowing.length === 0 || !paneBounds
      ? []
      : [...pane.querySelectorAll("*")]
        .filter(visible)
        .flatMap((node) => {
          const rect = node.getBoundingClientRect();
          const ownOverflow = node.scrollWidth > node.clientWidth + 1;
          const outsidePane = rect.left < paneBounds.left - 1 || rect.right > paneBounds.right + 1;
          if (!ownOverflow && !outsidePane) return [];
          const style = getComputedStyle(node);
          return [{
            node: describe(node),
            className: node.className,
            text: (node.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 100),
            clientWidth: node.clientWidth,
            scrollWidth: node.scrollWidth,
            left: Number(rect.left.toFixed(1)),
            right: Number(rect.right.toFixed(1)),
            whiteSpace: style.whiteSpace,
            minWidth: style.minWidth,
          }];
        })
        .slice(0, 20);
    const controls = [...new Set(document.querySelectorAll(interactiveSelector))]
      .filter((node) => node.closest("#settings-view") && visible(node));
    const unnamed = controls
      .filter((node) => accessibleName(node) === "")
      .map(describe);
    const outOfBounds = controls.flatMap((node) => {
      const rect = node.getBoundingClientRect();
      return rect.left < -1 || rect.right > innerWidth + 1
        ? [{ node: describe(node), left: rect.left, right: rect.right, viewport: innerWidth }]
        : [];
    });
    return { overflowing, overflowSources, unnamed, outOfBounds, controls: controls.length };
  }, INTERACTIVE_SELECTOR);
}

/* The largest finite preference surface the renderer can enumerate: every
 * action has an override, every optional shortcut is hidden, and every typed
 * terminal field is at its declared boundary. It grows automatically when a
 * registry grows; the fixture contains no second action count or field cap. */
export async function maximalSettingsFixture(page, base) {
  return page.evaluate((snapshot) => {
    const next = JSON.parse(JSON.stringify(snapshot));
    next.keybindings = Object.fromEntries(ACTIONS.map((action, index) => [
      action.id,
      [`mod+alt+shift+f${index + 1}`],
    ]));
    next.hidden_shortcuts = SHORTCUT_ROWS.slice(0, -1).map(({ name }) => name);
    next.ctrl_tab_order_mode = "sequential";
    next.terminal_shortcut_policy = "terminal-first";
    next.workspace_creation_prefs = {
      directory: "/Users/example/zerocode/workspaces/with-a-deliberately-long-directory-name",
      nest_workspaces: false,
    };
    next.floating_workspace = {
      enabled: true,
      cwd: "/Users/example/floating/workspace/with-a-deliberately-long-seat-name",
      trigger_location: "status-bar",
    };
    next.setup_script_launch_mode = "split-horizontal";
    next.open_in_applications = Array.from(
      { length: next.open_in_applications_spec.max },
      (_, index) => ({
        id: `fixture-${index + 1}`,
        label: `Editor With A Deliberately Long Name ${index + 1}`,
        command: `editor-${index + 1} --new-window --profile fixture-${index + 1}`,
      }),
    );
    next.skip_delete_worktree_confirm = true;
    next.skip_delete_automation_confirm = true;
    next.usage_percentage_display = "remaining";
    next.status_bar_usage_mode = "compact";
    next.show_titlebar_app_name = false;
    next.show_menu_bar_icon = false;
    next.quit_on_close = true;
    next.minimize_to_tray_on_close = true;
    next.ui_zoom_level = next.ui_zoom_spec.max_level;
    next.app_font_family = "JetBrains Mono";
    next.compact_worktree_cards = true;
    next.show_git_ignored_files = false;
    next.source_control_group_order = "untracked-first";
    next.source_control_compare_base = "branch-upstream";
    next.refresh_local_base_ref_on_worktree_create = true;
    next.left_sidebar_appearance_mode = "tinted";
    next.left_sidebar_tint_color = "#336699";
    next.left_sidebar_tint_opacity = next.left_sidebar_appearance_spec.tint_opacity.max;
    next.browser = {
      ...next.browser,
      open_links_in_app: true,
      open_links_in_app_modifier_inverts: true,
      restore_tabs: true,
      default_zoom_level: next.browser_zoom_spec.max_level,
      open_tabs: ACTIONS.map((action, index) =>
        `https://settings-fixture.invalid/${index + 1}/${encodeURIComponent(action.id)}`),
      user_agents: [
        {
          host: "settings-fixture.invalid",
          agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.3 Safari/605.1.15 settings-fixture",
        },
        { host: "x.test", agent: "UA-x" },
      ],
    };
    const spec = next.terminal_prefs_spec;
    next.terminal_prefs = {
      ...next.terminal_prefs,
      font_size: spec.font_size.max,
      font_family: "JetBrains Mono",
      ligatures: "on",
      mac_option_as_alt: spec.mac_option_as_alt_modes.at(-1),
      jis_yen_to_backslash: true,
      windows_shell: spec.windows_shells.at(-1),
      windows_powershell_implementation:
        spec.windows_powershell_implementations.at(-1),
      theme_dark: Object.keys(spec.terminal_themes).at(-1),
      use_separate_light_theme: true,
      theme_light: Object.keys(spec.terminal_themes).at(0),
      color_overrides: Object.fromEntries(
        spec.color_override_groups
          .flatMap((group) => group.keys)
          .map((key, index) => [key, `#${(index + 1).toString(16).padStart(6, "0")}`]),
      ),
      leading: Number((spec.leading.max * spec.leading_base).toFixed(4)),
      weight: spec.weight.max,
      cursor_style: spec.cursor_styles.at(-1),
      cursor_opacity: spec.cursor_opacity.max,
      padding_x: spec.padding_x.max,
      padding_y: spec.padding_y.max,
      sensitivity: spec.sensitivity.max,
      fast_scroll_sensitivity: spec.fast_scroll_sensitivity.max,
      tui_scroll_sensitivity: spec.tui_scroll_sensitivity.max,
      scrollback: spec.scrollback.max,
      word_separators: "x".repeat(spec.word_separators_max_chars),
      cursor_blink: true,
      focus_follows_mouse: true,
      hide_mouse_while_typing: true,
      allow_osc52_clipboard: true,
      inactive_pane_opacity: spec.inactive_pane_opacity.max,
      divider_color_dark: "#123456",
      divider_color_light: "#abcdef",
      divider_thickness_px: spec.divider_thickness_px.max,
    };
    next.editing_prefs = {
      ...next.editing_prefs,
      editor_auto_save: true,
      editor_auto_save_delay_ms: next.editing_prefs_spec.auto_save_delay_ms.max,
      editor_minimap_enabled: true,
      rich_markdown_spellcheck_enabled: true,
      markdown_review_tools_enabled: true,
      editor_font_family: "JetBrains Mono",
      combined_diff_file_tree_visible_by_default: true,
      primary_selection_middle_click_paste: true,
    };
    return next;
  }, base);
}

export async function measureSettingsPerformance(page, fixture, panes) {
  const { warmups, samples, budgetsMs } = SETTINGS_QUALITY_SPEC.performance;
  await page.evaluate(() => {
    window.__SETTINGS_LONG_TASKS__ = [];
    window.__SETTINGS_LONG_TASK_OBSERVER__?.disconnect();
    window.__SETTINGS_LONG_TASK_OBSERVER__ = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        window.__SETTINGS_LONG_TASKS__.push({
          startTime: entry.startTime,
          duration: entry.duration,
        });
      }
    });
    window.__SETTINGS_LONG_TASK_OBSERVER__.observe({ type: "longtask", buffered: false });
  });

  const operations = Object.keys(budgetsMs);
  const timings = Object.fromEntries(operations.map((name) => [name, []]));
  const spans = [];
  for (const [operationIndex, operation] of operations.entries()) {
    for (let sample = -warmups; sample < samples; sample += 1) {
      const span = await page.evaluate(async ({ fixture: full, operation: name, panes: ids, seed }) => {
        const settle = () => new Promise((done) =>
          requestAnimationFrame(() => requestAnimationFrame(done)));
        const search = document.getElementById("settings-search");
        if (name === "open") {
          setSettingsOpen(false);
          await settle();
        } else {
          setSettingsOpen(true);
          search.value = "";
          paintSettingsSearch();
          showSettingsPane(ids[seed % ids.length]);
          await settle();
        }
        const started = performance.now();
        if (name === "open") {
          setSettingsOpen(true);
        } else if (name === "search") {
          search.value = "terminal";
          search.dispatchEvent(new Event("input"));
        } else if (name === "pane_switch") {
          showSettingsPane(ids[(seed + 1) % ids.length]);
        } else if (name === "snapshot_apply") {
          applySettingsSnapshot({ ...full, revision: settingsRevision + 1 });
        } else {
          throw new Error(`unknown performance operation: ${name}`);
        }
        await settle();
        const ended = performance.now();
        return { started, ended, duration: ended - started };
      }, { fixture, operation, panes, seed: sample + warmups + operationIndex });
      spans.push({ operation, sample, ...span });
      if (sample >= 0) timings[operation].push(span.duration);
    }
  }

  const rawLongTasks = await page.evaluate(() => {
    window.__SETTINGS_LONG_TASK_OBSERVER__?.disconnect();
    return window.__SETTINGS_LONG_TASKS__ ?? [];
  });
  const longTasks = rawLongTasks
    .map((task) => {
      const context = spans.find(
        (span) => task.startTime >= span.started && task.startTime < span.ended,
      );
      return context
        ? { ...task, operation: context.operation, sample: context.sample }
        : task;
    })
    // Warmups exist to absorb JIT/font/layout cold starts and are already
    // excluded from p95. Applying a stricter long-task gate to those same
    // discarded samples made the two halves of one performance contract
    // disagree. Unattributed tasks are outside a measured operation too.
    .filter((task) => Number.isInteger(task.sample) && task.sample >= 0);
  const measured = Object.fromEntries(Object.entries(timings).map(([name, values]) => [name, {
    samples_ms: values.map((value) => Number(value.toFixed(3))),
    p95_ms: Number(percentile(values, 0.95).toFixed(3)),
    budget_ms: budgetsMs[name],
  }]));
  return {
    fixture: {
      actions: Object.keys(fixture.keybindings).length,
      hidden_shortcuts: fixture.hidden_shortcuts.length,
      restored_tabs: fixture.browser.open_tabs.length,
      open_in_applications: fixture.open_in_applications.length,
      word_separator_chars: fixture.terminal_prefs.word_separators.length,
    },
    operations: measured,
    long_tasks: longTasks,
  };
}

export async function writeQualityReport(report) {
  const path = process.env.SETTINGS_QUALITY_REPORT;
  const serialized = `${JSON.stringify(report, null, 2)}\n`;
  if (path) {
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, serialized, "utf8");
  }
  console.log(`SETTINGS_QUALITY ${JSON.stringify(report)}`);
}

export function performanceFailures(performance) {
  const overBudget = Object.entries(performance.operations).flatMap(([name, result]) =>
    !frameBudgetHolds(result.p95_ms, result.budget_ms)
      ? [{ operation: name, p95_ms: result.p95_ms, budget_ms: result.budget_ms }]
      : []);
  return { overBudget, longTasks: machineIsLoudNow() || onHostedRunner() ? [] : performance.long_tasks };
}

export async function settlePaint(page, timeoutMs = 5_000) {
  await page.evaluate(async (deadlineMs) => {
    const nextPaint = () => new Promise((done) =>
      requestAnimationFrame(() => requestAnimationFrame(done)));
    let phase = "first paint";
    let deadline;
    const moving = () => document.getAnimations({ subtree: true }).some((animation) => {
      const iterations = animation.effect?.getTiming().iterations;
      return iterations !== Infinity && (animation.pending || !["finished", "idle"].includes(animation.playState));
    });
    const paint = async () => {
      await nextPaint();
      for (;;) {
        phase = "finite animations";
        while (moving()) await nextPaint();
        phase = "last paint";
        await nextPaint();
        if (!moving()) return;
      }
    };
    const timedOut = new Promise((_resolve, reject) => {
      deadline = setTimeout(() => {
        const animations = document.getAnimations({ subtree: true }).slice(0, 24).map((animation) => ({
          target: animation.effect?.target?.id ?? animation.effect?.target?.tagName,
          name: animation.animationName ?? animation.transitionProperty,
          state: animation.playState,
          pending: animation.pending,
          rate: animation.playbackRate,
          iterations: String(animation.effect?.getTiming().iterations),
        }));
        reject(new Error(`settings paint did not settle: ${JSON.stringify({ phase, visibility: document.visibilityState, animations })}`));
      }, deadlineMs);
    });
    try {
      await Promise.race([paint(), timedOut]);
    } finally {
      clearTimeout(deadline);
    }
  }, timeoutMs);
}

function percentile(values, quantile) {
  const sorted = [...values].sort((left, right) => left - right);
  if (sorted.length === 0) return 0;
  const index = Math.max(0, Math.ceil(sorted.length * quantile) - 1);
  return sorted[index];
}
