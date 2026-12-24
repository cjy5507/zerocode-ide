/* An installed assistant's home is a view of this conversation. Keep the
 * conversation mounted and inert until the person comes back. */
self.phoneTeamHome = function phoneTeamHome(context, assistant) {
  "use strict";
  const { t, node, icon, button, entry, sheet, dismiss, clock, haptic, prose, place } = context;
  const artwork = document.querySelector('meta[name="assistant-room"]');
  const COLOURS = ["sky", "sage", "peach", "lilac", "honey", "mist"], HEADS = ["antenna", "bunny", "cat", "bare"];
  // The three of the picture first.
  const LOOKS = ["sky.antenna", "peach.bunny", "sage.bare", "lilac.cat", "honey.antenna", "mist.bunny"];
  const profiles = () => assistant.binding().teamProfiles;
  const label = person => assistant.alias(person) || person.name;
  const relationship = (a, b) => profiles().links.find(link =>
    (a.id === link.a && b.id === link.b) || (a.id === link.b && b.id === link.a))?.mode || "";
  const modeName = mode => t(mode ? "team.relation." + mode : "team.relationDefault");
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const looks = new Map();
  let current, room;

  function badge() {
    const art = node("img", "work-house-art");
    art.alt = "";
    art.src = artwork.content;
    return art;
  }

  // Each AI has a face of its own until the person gives it another.
  // Switching leads and renaming a member leave it alone.
  function look(id) {
    const ids = assistant.people().map(p => p.id).sort();
    for (const one of looks.keys()) if (!ids.includes(one)) looks.delete(one);
    for (const one of ids) if (!looks.has(one)) looks.set(one, LOOKS.find(value => ![...looks.values()].includes(value)) ?? LOOKS[0]);
    return profiles().looks?.[id] ?? looks.get(id) ?? LOOKS[0];
  }

  function portrait(person) {
    const face = node("span", "work-house-face", assistant.robot(person.id));
    face.setAttribute("aria-hidden", "true");
    face.title = person.name;
    return face;
  }

  function crew() {
    const people = assistant.people();
    const row = node("span", "work-house-stack");
    const shown = people.slice(0, 3);
    row.append(...shown.map(portrait));
    if (shown.length < people.length) row.append(node("span", "work-house-extra", "+" + (people.length - shown.length)));
    return row;
  }

  function close() {
    if (current?.isConnected) dismiss();
    current = null;
    room?.leave();
    room = null;
  }

  function present(title, body) {
    sheet(title, body);
    current = body.closest("dialog");
    current.classList.add("work-house-sheet");
    return current;
  }

  function section(title, action) {
    return node("div", "work-house-heading", node("strong", "", title), action);
  }

  function open(root) {
    if (room || !root.isConnected) return;
    const previous = document.activeElement;
    const siblings = [...root.children].filter(child => !child.inert);
    const homeName = t("team.home", { name: assistant.name() });
    const back = button("work-icon", t("team.back"), close, "back", true);
    const replay = button("work-link work-house-play", "", play);
    const title = node("h2", "work-subheading", homeName);
    const head = node("header", "work-house-bar", back, title, replay);
    const stage = node("div", "work-house-room", badge());
    const tabs = node("div", "work-house-tabs");
    const heading = node("div", "work-house-heading");
    const content = node("div", "work-house-content");
    const pane = node("section", "work-house-pane", tabs, content);
    const screen = node("section", "work-house-screen", head, stage, pane);
    screen.setAttribute("aria-label", homeName);
    tabs.setAttribute("role", "group");
    tabs.setAttribute("aria-label", homeName);
    content.tabIndex = 0;
    let selected, report, panel, position = null, timer, playing = false;
    // Read the currently displayed turns only. Photos, hidden assistant
    // memory, tool results and other conversations are never fetched.
    let trail;
    const range = node("input", "work-house-range");
    range.type = "range";
    range.min = 0;
    range.setAttribute("aria-label", t("team.today"));
    const pause = button("work-icon", t("team.pause"), () => {
      if (!playing && position === trail.length - 1) position = 0;
      playing = !playing;
      advance();
    }, "stop", true);
    const bar = node("div", "work-house-playback", range, pause);
    stage.after(bar);
    const renderSpeaker = (title, message) => {
      const label = node("strong", "", title);
      const words = node("div", "work-prose");
      if (message.role === "assistant") {
        prose(words, message.text);
        assistant.attachComparison(words, message);
      } else words.textContent = message.text;
      return node("article", "work-house-answer", label, words);
    };
    function advance() {
      clearTimeout(timer);
      const message = trail[position];
      if (!message) return;
      const name = message.role === "user" ? t("work.me") : assistant.name();
      const stamp = name + " · " + clock(message.at);
      range.value = position;
      range.setAttribute("aria-valuetext", stamp);
      content.replaceChildren(renderSpeaker(stamp, message));
      content.scrollTop = 0;
      if (position === trail.length - 1) playing = false;
      const action = t(playing ? "team.pause" : "team.play");
      pause.setAttribute("aria-label", action);
      pause.title = action;
      pause.replaceChildren(icon(playing ? "pause" : "play"));
      pause.hidden = trail.length < 2;
      if (playing) timer = setTimeout(() => {
        if (!screen.isConnected || document.hidden || current?.isConnected) {
          playing = false;
        } else position++;
        advance();
      }, context.pace.replayMs);
    }
    range.addEventListener("input", () => {
      playing = false;
      position = range.valueAsNumber;
      advance();
    });
    function play() {
      if (position !== null) return select(selected);
      position = 0;
      playing = !still.matches;
      paintReplay();
      advance();
    }
    function paintReplay() {
      const on = position !== null;
      if (!on) {
        const today = new Date().toDateString();
        trail = assistant.events().filter(item => item.text && new Date(item.at).toDateString() === today);
        range.max = Math.max(0, trail.length - 1);
      }
      bar.hidden = !on;
      replay.hidden = !trail.length;
      replay.replaceChildren(icon(on ? "close" : "play"), t(on ? "work.close" : "team.play"));
      replay.setAttribute("aria-pressed", String(on));
      screen.classList.toggle("work-house-playing", on);
    }

    const choices = [
      ["table", "team.talk", "people"],
      ["memory", "team.memory", "assistant"],
      ["today", "team.results", "history"],
    ];
    function select(key) {
      clearTimeout(timer);
      playing = false;
      position = null;
      selected = key;
      paintReplay();
      for (const el of screen.querySelectorAll("[data-place]")) {
        el.setAttribute("aria-pressed", String(el.dataset.place === key));
      }
      content.scrollTop = 0;
      if (key === "table") return showTeam();
      if (key === "memory") {
        content.replaceChildren(
          node("h3", "", t("memory.title")),
          node("p", "work-sub", t("memory.sub")),
          ...assistant.memoryRow(),
          button("work-choice", t("team.memoryOpen"), assistant.personalize, "assistant"),
          button("work-choice", t("assistant.rename"), assistant.rename, "edit"));
        return;
      }
      showResult();
    }
    function showResult() {
      const turn = assistant.events().findLast(item => item.role === "assistant" && item.text);
      content.replaceChildren(
        section(t("team.latestAnswer"), button("work-link", t("assistant.threads"), assistant.threads, "history")),
        turn ? renderSpeaker(clock(turn.at), turn) : node("p", "work-sub", t("team.noAnswer")));
    }

    function showTeam() {
      const people = assistant.people();
      const active = assistant.activeTeam();
      const participants = people.filter(p => p.id === assistant.binding().agent || active?.ids.includes(p.id));
      const setup = button("work-link", t(people.length > 1 ? "team.edit" : "assistant.accounts"),
        people.length > 1 ? assistant.chooseTeam : assistant.accounts, people.length > 1 ? "settings" : "plus");
      setup.disabled = assistant.busy();
      setup.dataset.setting = "team";
      const profilesButton = button("work-link", t("team.profiles"), edit, "people");
      profilesButton.dataset.setting = "profiles";
      const team = assistant.report();
      const parts = [heading];
      if (team?.jobs.length) {
        if (report !== team) {
          if (!report || report.turn !== team.turn) panel = assistant.card(team);
          panel.update(team);
          report = team;
        }
        parts.push(panel.node);
      } else {
        for (const person of people) {
          const name = node("span", "work-body", node("strong", "", label(person)));
          if (assistant.alias(person)) name.append(node("span", "work-sub", person.name));
          const member = button("work-house-member", portrait(person), () => edit(person));
          member.dataset.setting = "member-" + person.id;
          member.append(name);
          if (participants.includes(person)) {
            member.append(node("span", "work-house-member-status",
              t(person.id === assistant.binding().agent ? "team.coordinator" : "team.participant")));
          }
          member.append(icon("next"));
          parts.push(member);
        }
      }
      heading.replaceChildren(setup, profilesButton);
      place(content, parts);
    }

    for (const [key, word, symbol] of choices) {
      const spot = button("work-house-spot", node("span", "", t(key === "table" ? "team.table" : word)), () => select(key));
      const tab = button("", t(word), () => select(key), symbol);
      spot.dataset.place = tab.dataset.place = key;
      stage.append(spot);
      tabs.append(tab);
    }
    screen.addEventListener("keydown", event => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (position !== null) select(selected);
      else close();
    });
    siblings.forEach(child => { child.inert = true; });
    root.append(screen);
    room = {
      leave() {
        clearTimeout(timer);
        screen.remove();
        siblings.forEach(child => { child.inert = false; });
        if (previous?.isConnected) previous.focus({preventScroll: true});
      },
      refresh() {
        title.textContent = t("team.home", { name: assistant.name() });
        if (position !== null) return;
        paintReplay();
        if (selected === "table") showTeam();
        if (selected === "today") showResult();
      },
    };
    select("table");
    back.focus({preventScroll: true});
    haptic?.("light");
  }

  function edit(initial) {
    const people = assistant.people();
    const actions = assistant.binding().teamRelations;
    let stamp = assistant.teamStamp();
    let selected = people.find(p => p.id === initial?.id) || people[0];
    let pair = null;
    let saving = false;
    const map = node("div", "work-house-map");
    const form = node("div", "work-house-form");
    const status = node("p", "work-sub");
    status.setAttribute("role", "status");
    const body = node("div", "work-house-view", node("p", "work-sub", t("team.mapHint")), map, form, status, node("p", "work-sub", t("team.profileNotice")));
    const dialog = present(t("team.table"), body);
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
        const select = button("work-house-person", portrait(person), () => {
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

    async function save(change, row) {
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
      form.querySelector(`[data-of="${row}"] [aria-pressed="true"]`)?.focus({preventScroll: true});
      status.textContent = t(change.look ? "team.lookSaved" : "team.profileSaved");
      room?.refresh();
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
      form.replaceChildren(node("strong", "", t("team.look", { name: label(selected) })), ...lookChoices(locked),
        node("strong", "", t("team.nickname", { name: selected.name })),
        node("div", "work-house-edit", field, submit), node("p", "work-sub", t("assistant.renameHint")));
    }

    // The colours, then the heads, each on the face as it would become.
    function lookChoices(locked) {
      const now = look(selected.id), [colour, head] = now.split(".");
      return [["team.colour", COLOURS, value => value + "." + head], ["team.head", HEADS, value => colour + "." + value]]
        .map(([title, values, made]) => {
          const row = node("div", "work-house-looks", ...values.map(value => {
            const face = assistant.robot();
            face.dataset.look = made(value);
            const choice = button("", face, () => made(value) === now || save({ id: selected.id, look: made(value) }, title));
            choice.setAttribute("aria-label", t(title + "." + value));
            choice.setAttribute("aria-pressed", String(made(value) === now));
            choice.disabled = locked;
            return choice;
          }));
          row.dataset.of = title;
          row.setAttribute("role", "group");
          row.setAttribute("aria-label", t(title));
          return row;
        });
    }
    draw();
  }

  return { open, edit, close, look, crew, portrait, refresh: () => room?.refresh() };
};
