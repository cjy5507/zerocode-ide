/* 「집중 보기」 (2026-12-22, window artifact p-bd96c1f016579448): the web layout, for a person who asks for it with the
 * title bar's button. The right column takes the fold it already has, the project tree folds under its name, the tabs
 * stand in the title bar (shell-focus-layout.css), and the conversation list ends with the ones of before. Nothing is
 * taken away, and the same button gives back every fold as it stood. Loaded by the first press; off, it draws nothing. */
const focusLayout = (() => {
  "use strict";
  const PAST_ROWS = 40;
  const root = document.documentElement;
  const sheet = document.createElement("link");
  sheet.rel = "stylesheet";
  sheet.href = "./shell-focus-layout.css";
  const ready = new Promise((resolve, reject) => {
    sheet.onload = () => resolve();
    sheet.onerror = reject;
    document.head.appendChild(sheet);
  });

  const title = document.createElement("button");
  title.type = "button";
  title.className = "focus-title";
  title.setAttribute("aria-controls", "sidebar-scroll");
  title.append(iconNode("chevron"), document.createElement("span"));
  title.addEventListener("click", () => {
    root.toggleAttribute("data-focus-projects");
    sayTitle();
  });
  el("sidebar-title").after(title);

  CHAT_LIST_GROUPS.push({ name: "past", key: "chatList.past", word: "지난 대화", icon: "archive" });

  let on = false;
  let working = 0;
  // What stood before the view: given back when it goes.
  let before = null;
  let sessions = [];
  let retry = 0;

  function sayTitle() {
    const name = el("sidebar-title").textContent;
    writeAttribute(title, "aria-expanded", String(root.hasAttribute("data-focus-projects")));
    writeTextContent(title.lastElementChild, working ? t("view.focusProjects", "{{name}} · 작업 중 {{n}}", { name, n: working }) : name);
  }

  async function ask() {
    clearTimeout(retry);
    let answer = null;
    try {
      answer = await invoke("vault_sessions", {
        query: { sort: "updated", hide_empty: true, hide_summoned: true, limit: PAST_ROWS },
        force: false,
      });
    } catch (error) {
      showError(String(error));
    }
    if (!on || !answer) return;
    sessions = answer.groups.flatMap((group) => group.sessions).sort((one, two) => ageOf(two) - ageOf(one));
    paintChatList();
    retry = vaultAsksAgain(answer, () => void ask());
  }

  const ageOf = (session) => Date.parse(session.updated_at ?? session.modified_at) || 0;

  /* A conversation some pane still holds is that pane; any other is opened again where it ran. */
  function open(session) {
    const term = vaultLivePanes().get(`${session.agent}\n${session.session_id}`);
    if (term === undefined) void resumeVaultSession(session);
    else void openPaneFromBoard(term);
  }

  /* The list's last group, and how many conversations are at work (`chatListGroups`). */
  function fill(groups) {
    const rows = [...groups.values()].flat();
    working = rows.filter((row) => row.said === "working").length;
    if (!on) return;
    sayTitle();
    const listed = new Set(rows.map((row) => row.key));
    groups.set("past", sessions
      .map((session) => ({
        kind: "past",
        term: null,
        key: `session:${session.session_id}`,
        said: "past",
        waitKind: "",
        at: ageOf(session),
        title: vaultTitle(session),
        agent: session.agent,
        project: basename(session.cwd ?? ""),
        branch: session.branch ?? "",
        word: vaultDockAge(session.updated_at ?? session.modified_at),
        card: null,
        open: () => open(session),
      }))
      .filter((row) => !listed.has(row.key) && !listed.has(row.key.replace("session:", "wire:"))));
  }

  function set(next) {
    on = next;
    if (on) {
      before = { aside: folded.aside, today: chatListOpen.has("today") };
      root.dataset.focusLayout = "on";
      setPanelFolded("aside", true);
      chatListOpen.add("today").add("past");
      void ask();
    } else {
      delete root.dataset.focusLayout;
      root.removeAttribute("data-focus-projects");
      clearTimeout(retry);
      // A column the person opened meanwhile is theirs.
      if (folded.aside) setPanelFolded("aside", before.aside);
      if (!before.today) chatListOpen.delete("today");
      releaseChatListHeld();
    }
    el("toggle-focus").setAttribute("aria-pressed", String(on));
    paintChatList();
    sayTitle();
    // The strip's room changed hands: the panes under it are measured again.
    queueMicrotask(resizeAllTerminals);
  }

  return { ready, fill, toggle: () => set(!on) };
})();
