/* One draft in one sheet. Only the paired PC supplies locations and launch
 * choices. Closing the sheet discards late reads and never repeats a write. */
self.phoneTask = function phoneTask(context) {
  "use strict";
  const { t, button, node, entry, sheet, icon, issue, agentMark, request, requestId, opened } = context;
  const panel = node("div", "work-task");
  const note = node("p", "work-sub");
  note.setAttribute("role", "status");
  sheet(t("task.new"), panel, note);
  const dialog = panel.closest("dialog");
  const endpoint = "/api/workspaces";
  const prompt = entry(t("task.prompt"), () => prompt.blur(), 3);
  const run = button("work-primary", t("task.run"), start, "up");
  let catalog;
  // A new task begins with what the last one here was started with. Of its
  // folder only the names are kept: the PC's key for one ends within minutes.
  let { selected, agent, model } = phoneTask.last ?? {};
  let busy = false;
  const sub = (s) => node("span", "work-sub", s);
  const location = (root, path) => [root.name, ...path].join(" / ");
  const named = ({ name, parent }) => (catalog?.roots ?? []).filter((root) => root.name === name && !root.parent === !parent);
  const message = (text = "", error = false) => {
    note.hidden = !text;
    note.textContent = text;
    note.dataset.error = String(error);
  };
  function show(...items) {
    message();
    panel.replaceChildren(...items);
    dialog.scrollTop = 0;
  }
  const choice = (title, hint, symbol, action, picked = null) => {
    const body = node("span", "work-body", title);
    if (hint) body.append(sub(hint));
    const item = button("work-choice", body, action);
    item.prepend(symbol);
    if (picked !== false) item.append(icon(picked ? "ok" : "next"));
    if (picked != null) item.setAttribute("aria-pressed", String(picked));
    return item;
  };
  const back = (where, action) => button("work-back", where, action, "back");

  async function ask(action, fields = {}) {
    if (busy || !panel.isConnected) return;
    busy = true;
    const write = !!fields.requestId;
    panel.inert = true;
    panel.setAttribute("aria-busy", "true");
    message(t(write ? "instruct.sending" : "task.loading"));
    const { status, value } = await request(endpoint, { action, ...fields });
    if (!panel.isConnected) return;
    busy = false;
    panel.inert = false;
    panel.removeAttribute("aria-busy");
    message();
    if (status === 200 && value) return value;
    if (status === 403) {
      show(sub(t("work.revoked")));
      void context.refresh();
      return;
    }
    // What the PC no longer has is chosen anew.
    const refused = value?.error;
    if (["root-changed", "agent-unavailable", "model-unavailable"].includes(refused)) {
      if (refused === "root-changed") selected = null;
      else model = null;
      if (refused === "agent-unavailable") agent = null;
      catalog = null;
      form();
    }
    const error = {
      "folder-name": "task.invalid", "folder-exists": "task.exists", "folder-unavailable": "task.missing",
      "root-changed": "task.expired", "agent-unavailable": "task.gone", "model-unavailable": "task.gone",
      "real-device-in-use": "instruct.busy",
      "delivery-unknown": "task.unknown", "duplicate-request": "task.unknown",
    }[refused] || (write && (!status || status >= 500) ? "task.unknown" : "task.failed");
    if (error === "task.unknown") show();
    if (!write) catalog = null;
    message(t(error), true);
  }

  function canStart() {
    const text = prompt.value.trim();
    const error = issue(text);
    run.disabled = !selected || !agent || !text || !!error;
    message(error, !!error);
  }
  prompt.addEventListener("input", canStart);
  async function start() {
    if (busy || run.disabled) return;
    if (!selected.root.id) {
      catalog = await ask("catalog");
      if (!catalog) return;
      const same = named(selected.root);
      if (same.length !== 1) {
        selected = null;
        form();
        return message(t("task.expired"), true);
      }
      selected = { ...selected, root: same[0] };
    }
    const result = await ask("start", {
      folder: { root: selected.root.id, path: selected.path }, agent: agent.id, model: model?.id, text: prompt.value.trim(),
      requestId: requestId(),
    });
    if (!result?.pane) return;
    const { name, parent } = selected.root;
    phoneTask.last = { selected: named(selected.root).length === 1 ? { ...selected, root: { name, parent } } : null, agent, model };
    opened(result.pane);
  }

  function form() {
    const locationRow = choice(selected?.label || t("task.location"), t("task.folder"), icon("folder"), roots);
    const agentRow = choice(agent?.name || t("task.agent"), "", agent ? agentMark(agent.id) : icon("assistant"), agents);
    show(locationRow, agentRow);
    if (agent) panel.append(choice(model?.display_name || model?.id || t("task.default"), model?.provider || t("task.model"),
      agentMark(model?.provider, agent.id), models));
    panel.append(prompt, run);
    canStart();
  }

  async function load() {
    if (!catalog) catalog = await ask("catalog");
    return catalog;
  }

  async function roots() {
    if (!await load()) return;
    show(back(t("task.folder"), form), node("p", "work-sub", t("task.scope")),
      ...catalog.roots.map((root) => choice(root.name, t(root.parent ? "task.parent" : "task.project"),
        icon("folder"), () => browse(root, []))));
  }

  async function browse(root, path) {
    const folder = { root: root.id, path };
    const label = location(root, path);
    function use(parts) {
      selected = { root, path: parts, label: location(root, parts) };
      form();
    }
    const up = () => path.length ? browse(root, path.slice(0, -1)) : roots();
    const list = node("div");
    async function read(after) {
      const page = await ask("browse", { folder, after });
      if (!page) return;
      if (!after) show(node("div", "work-line", back(label, up),
        button("work-link", t("task.add"), create, "plus")),
        button("work-primary", t("task.use"), () => use(path), "ok"), list);
      list.querySelector(".work-link")?.remove();
      for (const name of page.names) {
        list.append(choice(name, "", icon("folder"), () => browse(root, [...path, name])));
      }
      if (page.more) list.append(button("work-link", t("task.more"), () => read(page.names.at(-1)), "down"));
    }
    function create() {
      const name = entry(t("task.name"), () => name.blur());
      const make = button("work-primary", t("task.create"), async () => {
        const result = await ask("create", { folder, name: name.value.trim(), requestId: requestId() });
        if (!result?.created) return;
        use([...path, result.created]);
        message(t("task.created"));
      }, "plus");
      make.disabled = true;
      name.addEventListener("input", () => { make.disabled = !name.value.trim(); });
      show(back(label, () => browse(root, path)), name, make);
      name.focus();
    }
    await read();
  }

  function picker(title, rows, selectedId, render) {
    const list = node("div");
    const filter = entry(t("task.filter"), () => filter.blur());
    filter.type = "search";
    const draw = () => {
      const q = filter.value.trim().toLocaleLowerCase();
      const matches = rows.filter((row) =>
        [row.name, row.display_name, row.provider, row.id].join(" ").toLocaleLowerCase().includes(q));
      list.replaceChildren(...matches.map((row) => render(row, row.id === selectedId)));
      if (!matches.length) list.append(sub(t("work.noMatch")));
    };
    filter.addEventListener("input", draw);
    show(back(title, form), filter, list);
    draw();
  }

  async function agents() {
    if (!await load()) return;
    if (!catalog.agents.length) return message(t("task.none"), true);
    picker(t("task.agent"), catalog.agents, agent?.id, (row, picked) =>
      choice(row.name, "", agentMark(row.id), () => {
        if (!picked) model = null;
        agent = row;
        form();
      }, picked));
  }

  async function models() {
    const answer = await ask("models", { agent: agent.id });
    if (!answer) return;
    const rows = [{ id: "", display_name: t("task.default") }, ...answer.models];
    picker(t("task.model"), rows, model?.id || "", (row, picked) =>
      choice(row.display_name || row.id, row.provider, agentMark(row.provider, agent.id), () => {
        model = row.id ? row : null;
        form();
      }, picked));
  }

  form();
};
