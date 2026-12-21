/* Installed app only. The conversation stays mounted behind these sheets.
 * The phone validates and stores edits. A label is never an address. */
self.phoneTeamHome = function phoneTeamHome(context, assistant) {
  "use strict";
  const { t, node, icon, button, entry, agentMark, sheet, dismiss, clock, haptic } = context;
  const image = document.querySelector('meta[name="assistant-room"]')?.content;
  const profiles = () => assistant.binding().teamProfiles;
  const label = person => assistant.alias(person) || person.name;
  const relationship = (a, b) => profiles().links.find(link =>
    (a.id === link.a && b.id === link.b) || (a.id === link.b && b.id === link.a))?.mode || "";
  const modeName = mode => t(mode ? "team.relation." + mode : "team.relationDefault");
  let current;

  function badge() {
    const art = node("img", "work-house-art");
    art.alt = "";
    art.src = image;
    return art;
  }

  function close() {
    if (current?.isConnected) dismiss();
    current = null;
  }

  function present(title, body, action) {
    sheet(title, body);
    current = body.closest("dialog");
    current.classList.add("work-house-sheet");
    if (action) current.querySelector("header h2").after(action);
    return current;
  }

  function section(title, action) {
    return node("div", "work-house-heading", node("strong", "", title), action);
  }

  // Turn text already visible on this device. No private tool results, hidden
  // handoff notes or new model requests. One range works for any chat length.
  function replay() {
    const today = new Date().toDateString();
    const events = assistant.events().filter(event => event.text && new Date(event.at).toDateString() === today);
    if (!events.length) return present(t("team.today"), node("div", "work-house-view",
      node("p", "work-sub", t("team.todayEmpty")), button("work-choice", t("assistant.threads"), assistant.threads, "history")));
    const heading = node("strong");
    const words = node("p", "work-house-text");
    const range = node("input", "work-house-range");
    range.type = "range";
    range.min = 0;
    range.max = events.length - 1;
    range.setAttribute("aria-label", t("team.today"));
    const body = node("div", "work-house-view", heading, words);
    const dialog = present(t("team.today"), body);
    const draw = () => {
      const turn = events[range.valueAsNumber];
      const author = turn.role === "user" ? t("work.me") : assistant.name();
      const stamp = author + " · " + clock(turn.at);
      range.setAttribute("aria-valuetext", stamp);
      heading.textContent = stamp;
      words.textContent = turn.text;
      words.scrollTop = 0;
    };
    range.value = range.max;
    if (events.length > 1) body.prepend(range);
    range.addEventListener("input", draw);
    draw();
    body.append(button("work-choice", t("assistant.threads"), assistant.threads, "history"));
    dialog.addEventListener("close", () => words.replaceChildren(), { once: true });
  }

  function open() {
    const people = assistant.people();
    const [lead] = people;
    const roster = assistant.activeTeam();
    const active = people.filter(person => person === lead || roster?.ids.includes(person.id));
    const stage = node("div", "work-house-room", badge());
    const profilesButton = button("work-link", t("team.profiles"), edit, "edit");
    const body = node("div", "work-house-view", stage,
      section(roster ? t("team.chat", { n: active.length }) : t("team.onDuty"), profilesButton));
    const configure = people.length > 1 ? assistant.chooseTeam : assistant.accounts;
    const change = button("work-choice work-house-crew", node("span", "work-body",
      node("span", "work-house-people", ...active.map(p => agentMark(p.id, p.name))),
      node("span", "work-sub", active.map(label).join(" · "))), configure);
    change.append(node("span", "work-house-action", t(people.length > 1 ? "team.edit" : "assistant.accounts")), icon("next"));
    change.disabled = assistant.busy();
    body.append(change);
    for (const [key, show, symbol] of [
      ["memory", assistant.personalize, "assistant"], ["today", replay, "history"], ["table", edit, "people"],
    ]) {
      const control = button("work-house-spot", node("span", "", t("team." + key)), show, symbol);
      control.dataset.place = key;
      stage.append(control);
    }
    const report = assistant.report();
    if (report?.jobs.some(job => job.review || job.report)) {
      body.append(node("strong", "", t("team.last")));
      // The compact view shows real contributions and who responded to whom.
      for (const job of report.jobs) {
        const words = job.review || job.report;
        if (!words) continue;
        const title = job.review && job.replyTo ? job.name + " → " + job.replyTo : job.name;
        body.append(node("details", "work-house-report",
          node("summary", "work-line", agentMark(job.id, job.name), node("strong", "work-body", title), icon("down")),
          node("p", "work-house-text", words)));
      }
    }
    present(t("team.home", { name: assistant.name() }), body,
      button("work-icon", t("assistant.rename"), assistant.rename, "edit", true));
  }

  function edit() {
    const people = assistant.people();
    const actions = assistant.binding().teamRelations;
    let stamp = assistant.teamStamp();
    let selected = people[0];
    let pair = null;
    let saving = false;
    const map = node("div", "work-house-map");
    const form = node("div", "work-house-form");
    const status = node("p", "work-sub");
    status.setAttribute("role", "status");
    const body = node("div", "work-house-view", map, form, status, node("p", "work-sub", t("team.profileNotice")));
    const dialog = present(t("team.profiles"), body, button("work-icon", t("team.home", { name: assistant.name() }), open, "back", true));
    const busy = () => assistant.busy() || saving || stamp !== assistant.teamStamp();
    const edges = people.flatMap((a, i) => people.slice(i + 1).map(b => [a, b]));
    // A complete circular graph has crossing edges when pairs outnumber
    // people. Then just list the selected person's partners below the picker.
    const list = edges.length > people.length;
    const points = people.map((_, i) => {
      if (people.length === 1) return [50, 50];
      const angle = (i + 1 / 2) * 2 * Math.PI / people.length;
      return [50 + Math.sin(angle) * 36, 50 + Math.cos(angle) * 32];
    });
    function place(el, [x, y]) {
      el.style.left = x + "%";
      el.style.top = y + "%";
    }

    function drawMap() {
      map.classList.toggle("work-house-list", list);
      map.classList.toggle("work-house-row", !list && people.length <= 2);
      const members = people.map((person, index) => {
        const select = button("work-house-person", agentMark(person.id, person.name), () => {
          if (saving) return;
          selected = person;
          pair = null;
          draw();
          map.querySelector('[aria-pressed="true"]')?.focus({preventScroll: true});
        });
        select.append(node("span", "", label(person)));
        select.title = person.name;
        select.setAttribute("aria-pressed", String(!pair && selected === person));
        if (!list) place(select, points[index]);
        return select;
      });
      map.replaceChildren(...members);
      if (!edges.length) return;
      const lines = icon("people").cloneNode(false);
      lines.classList.add("work-house-lines");
      lines.setAttribute("viewBox", "0 0 100 100");
      lines.setAttribute("preserveAspectRatio", "none");
      if (!list) map.prepend(lines);
      for (const edge of edges) {
        const [a, b] = edge;
        if (list && !edge.includes(selected)) continue;
        const title = label(a) + " ↔ " + label(b);
        const mode = modeName(relationship(a, b));
        const link = button("work-house-edge", node("span", "", mode), () => {
          if (saving) return;
          pair = edge;
          draw();
          map.querySelector('.work-house-edge[aria-pressed="true"]')?.focus({preventScroll: true});
        });
        link.setAttribute("aria-label", title + " · " + mode);
        link.setAttribute("aria-pressed", String(pair === edge));
        if (list) {
          link.prepend(node("span", "work-body", title));
        } else {
          const [x, y] = points[people.indexOf(a)], [u, v] = points[people.indexOf(b)];
          const line = document.createElementNS(lines.namespaceURI, "line");
          line.setAttribute("x1", x);
          line.setAttribute("y1", y);
          line.setAttribute("x2", u);
          line.setAttribute("y2", v);
          lines.append(line);
          place(link, [(x + u) / 2, (y + v) / 2]);
        }
        map.append(link);
      }
    }

    async function save(change) {
      if (!dialog.isConnected || busy()) return;
      saving = true;
      form.inert = map.inert = true;
      status.textContent = "";
      const failure = await assistant.save(change);
      saving = false;
      if (!dialog.isConnected) return;
      form.inert = map.inert = false;
      stamp = assistant.teamStamp();
      if (failure) {
        status.textContent = t(failure);
        return;
      }
      haptic?.("light");
      draw();
      status.textContent = t("team.profileSaved");
    }

    function draw() {
      drawMap();
      const locked = busy();
      status.textContent = locked ? t("team.editBusy") : "";
      if (pair) {
        const [a, b] = pair;
        const mode = relationship(a, b);
        const options = node("div", "work-house-modes");
        form.replaceChildren(node("strong", "", label(a) + " ↔ " + label(b)), options,
          node("p", "work-sub", t(mode ? "team.hint." + mode : "team.relationDefaultHint")));
        for (const value of ["", ...actions]) {
          const row = button("work-choice", modeName(value), () => save({id: a.id, peer: b.id, mode: value}));
          row.setAttribute("aria-pressed", String(value === mode));
          row.disabled = locked || value === mode;
          options.append(row);
        }
        return;
      }
      const field = entry(t("team.nickname", { name: selected.name }), () => submit.click());
      field.placeholder = selected.name;
      field.maxLength = assistant.binding().nameMax;
      field.value = assistant.alias(selected) || "";
      const submit = button("work-primary", t("assistant.save"), () => save({ id: selected.id, name: field.value.trim() }));
      const update = () => { submit.disabled = locked || field.value.trim() === (assistant.alias(selected) || ""); };
      field.addEventListener("input", update);
      field.disabled = locked;
      update();
      form.replaceChildren(node("strong", "", t("team.nickname", { name: selected.name })),
        node("div", "work-house-edit", field, submit), node("p", "work-sub", t("assistant.renameHint")));
    }
    draw();
  }

  return { open, edit, close, badge };
};
