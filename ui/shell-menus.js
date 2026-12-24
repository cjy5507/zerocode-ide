/* The 새 에이전트 탭 chord, spent.
 *
 * The palette's own agent rows already know how to do this
 * ([`launchPaletteAgent`]) — the chord's whole job is deciding WHICH agent,
 * which is [`newAgentTabAgent`]. The catalog may not have been read yet when
 * this is the first thing pressed, the same ask [`openTermTab`] makes.
 *
 * Nothing installed is not an error and not a silent nothing: the original's
 * pick returns `null` there too, and the honest answer to "open a tab for the
 * agent" when there is no agent is the terminal this window can actually open.
 */
async function launchNewAgentTab() {
  if (agentRows.length === 0) await refreshAgents();
  const chosen = installedAgents().find((row) => row.id === newAgentTabAgent());
  if (!chosen) return openTermTab({ door: "terminal" });
  return launchPaletteAgent(chosen);
}

async function launchPaletteAgent(row) {
  try {
    const term = await launchAgentTab({
      agent: row.id,
      prompt: "",
      rows: 24,
      cols: 96,
    });
    mountTermTab(term, { agent: row.name });
  } catch (error) {
    showError(error);
  }
}

async function paintTabCreate() {
  const query = tcInput.value.trim();
  const stamp = ++tcStamp;
  const acts = [];
  // 두 박자로 그린다: 동기 행이 선 순간 한 번, 비동기 답이 다 든 뒤 한 번.
  // 한 번에 그리던 판은 뒷단이 느린 창에서 mobile_emulators·refreshAgents가
  // 돌아올 때까지 45px 빈 껍데기로 서 있었고(일지 실측 다섯 번, 최장 1.3초+),
  // 사람은 행이 있어야 할 자리 — 빈 판 밑 — 를 눌러 dismiss로 끝냈다.
  // 터미널 행은 동기라 첫 박자에 이미 누를 수 있다. 첫 박자의 빈 결과는
  // 문장을 세우지 않는다: 아직 다 듣지 않은 "결과 없음"은 거짓말이다.
  const paint = (settled) => {
    if (stamp !== tcStamp) return;
    // 빈 결과는 빈 판이 아니라 문장이다 — Orca의 EntryStatusRow. 다만 첫
    // 박자의 빈 결과는 아무것도 바꾸지 않는다: 서 있는 옛 행들이 tcActions와
    // 함께 그대로 남아, 답을 기다리는 동안에도 눌리는 채로 있는다.
    if (acts.length === 0) {
      if (!settled) return;
      tcActions = acts;
      tcSelected = 0;
      const none = document.createElement("div");
      none.className = "tc-none";
      none.textContent = t("tabs.createNone", "결과 없음");
      tcRows.replaceChildren(none);
      return;
    }
    tcActions = acts;
    tcSelected = 0;
    tcRows.replaceChildren(...acts.map((row, at) => tcRowEl(row, at)));
  };
  const terminalRow = {
    glyph: "terminal",
    label: t("tabs.newTerminal", "새 터미널"),
    hint: optionalShortcutLabel("terminal.newTab") ?? "",
    words: ["terminal", "shell", "터미널", t("tabs.newTerminal", "새 터미널")],
    run: () => {
      openTermTab({ door: "terminal" });
    },
  };
  if (!query || tcMatches(query, terminalRow.words)) acts.push(terminalRow);
  // Orca's own keyword set for this row (tab.create.menu.options: markdown,
  // md, new markdown, new file, mark).
  const markdownRow = {
    glyph: "file",
    label: t("tabs.newMarkdown", "새 마크다운"),
    hint: "",
    words: ["markdown", "md", "new file", "mark", "마크다운", t("tabs.newMarkdown", "새 마크다운")],
    run: () => void newMarkdownTab(),
  };
  if (!query || tcMatches(query, markdownRow.words)) acts.push(markdownRow);
  // 토큰 사용량 화면. Orca 의 `ClaudeUsagePane` 자리이지만 우리 쪽 문은
  // 팔레트다 — 자주 여는 화면이 아니라 궁금할 때 찾는 화면이므로.
  const tokensRow = {
    glyph: "columns",
    label: t("tokens.tab", "토큰 사용량"),
    hint: "",
    // 검색어는 낱말이지 라벨이 아니다 — 그래서 카탈로그를 탄다. 일본어를 쓰는
    // 사람은 일본어로 찾을 수 있어야 하고, `tabs.simKeyword*` 도 같은 이유로
    // 번역된다.
    words: [
      "tokens",
      "usage",
      "cost",
      t("tokens.keywords", "토큰 사용량 비용"),
      t("tokens.tab", "토큰 사용량"),
    ],
    run: () => openTokensTab(),
  };
  if (!query || tcMatches(query, tokensRow.words)) acts.push(tokensRow);
  // Orca's keyword set for its browser row (tab.create.menu.options:
  // browser, new browser, browser tab, web) — 행 두 개다: 열리기 전에 자리를
  // 고른다(라이브 보고 2026-08-26 "반갈라서 열릴지 독립적으로 열릴지 열리기
  // 전에 선택"). 옆에 분할은 스테이지를 가르고, 단일 탭은 가르지 않고 지금
  // 판의 탭으로 선다 — 둘 다 IDE 안이다(별도 OS 창이 아니다: "ide에서
  // 열게 시켰는데 다른 창에 뜸"). 마지막 선택이 기억되어 먼저 선다.
  const browserSplitRow = {
    glyph: "globe",
    label: t("tabs.newBrowserSplit", "새 브라우저 탭 — 옆에 분할"),
    hint: "",
    words: [
      "browser", "new browser", "browser tab", "web", "split",
      "브라우저", "분할", t("tabs.newBrowser", "새 브라우저 탭"),
      t("tabs.newBrowserSplit", "새 브라우저 탭 — 옆에 분할"),
    ],
    run: () => {
      rememberBrowserPlacement("split");
      void openBrowserTab(undefined, { beside: true, splitNarrow: true });
    },
  };
  const browserSingleRow = {
    glyph: "globe",
    label: t("tabs.newBrowserSingle", "새 브라우저 탭 — 단일 창(분할 없음)"),
    hint: "",
    words: [
      "browser", "new browser", "browser tab", "web", "single", "full",
      "브라우저", "단일", t("tabs.newBrowser", "새 브라우저 탭"),
      t("tabs.newBrowserSingle", "새 브라우저 탭 — 단일 창(분할 없음)"),
    ],
    run: () => {
      rememberBrowserPlacement("single");
      void openBrowserTab(undefined);
    },
  };
  const browserRows = lastBrowserPlacement() === "single"
    ? [browserSingleRow, browserSplitRow]
    : [browserSplitRow, browserSingleRow];
  for (const row of browserRows) {
    if (!query || tcMatches(query, row.words)) acts.push(row);
  }
  const workspaceRow = {
    glyph: "globe",
    label: t("browser.workspace.new", "새 전용 작업 브라우저"),
    hint: t("browser.workspace.newHint", "관전 · 일시정지 · 내가 조작"),
    words: ["browser", "workspace", "agent", "watch",
      "브라우저", "작업", "관전", t("browser.workspace.new", "새 전용 작업 브라우저")],
    run: () => void openBrowserTab(undefined, { agentWorkspace: true, beside: true }),
  };
  if (!query || tcMatches(query, workspaceRow.words)) acts.push(workspaceRow);
  paint(false);
  // Orca의 시뮬레이터 행(hasSimulator·new/goto 한 쌍): 우리의 모바일
  // 에뮬레이터는 뷰포트 상자를 입은 브라우저 판이다(1-g19 프리셋 — DPR·
  // 모바일 UA는 명시된 wry 이음새 그대로). 하나 있으면 "이동"으로 바뀌고
  // 실행은 그 탭을 앞세운다 — Orca와 같은 단독성. 키워드는 실측 일곱.
  // Orca의 에뮬레이터는 브라우저가 아니라 진짜 iOS 시뮬레이터다(simctl —
  // 라이브 보고 2026-08-15 "왜 웹브라우저가 열려"). 행은 기계가 시뮬레이터를
  // 답할 때만 서고(hasSimulator), 실행은 기본 기기를 부팅해 Simulator 앱을
  // 앞세운다 — 판 안 스트림 내장은 명시된 다음 이음새. 모바일 '크기'는 기어
  // 메뉴의 뷰포트가 계속 맡는다.
  if (mobileEmulators === null) {
    mobileEmulators = invoke("mobile_emulators", {}).catch(() => []);
  }
  const simulators = await mobileEmulators;
  if (stamp !== tcStamp) return;
  if (Array.isArray(simulators) && simulators.length > 0) {
    const simulatorRow = {
      glyph: "phone",
      label: t("tabs.newSimulator", "새 모바일 에뮬레이터"),
      hint: "iOS",
      words: [
        "mobile emulator",
        "emulator",
        "simulator",
        "ios simulator",
        "iphone",
        "ipad",
        "mobile",
        t("tabs.simKeywordMobile", "모바일"),
        t("tabs.simKeywordEmulator", "에뮬레이터"),
        t("tabs.simKeywordIphone", "아이폰"),
        t("tabs.simKeywordIpad", "아이패드"),
        t("tabs.simKeywordSim", "시뮬레이터"),
        t("tabs.newSimulator", "새 모바일 에뮬레이터"),
      ],
      run: () => void openEmulatorTab(),
    };
    if (!query || tcMatches(query, simulatorRow.words)) acts.push(simulatorRow);
  }
  // Android 에뮬레이터: 기계가 AVD를 답할 때만 선다. iOS 미러와 달리 진짜
  // 인터랙티브 터널(adb tap/type) — 라이브 보고 2026-08-15 "실제로 터널과
  // 통신하면서".
  if (androidEmulators === null) {
    androidEmulators = invoke("android_emulators", {}).catch(() => []);
  }
  const avds = await androidEmulators;
  if (stamp !== tcStamp) return;
  if (Array.isArray(avds) && avds.length > 0) {
    const androidRow = {
      glyph: "phone",
      label: t("tabs.newAndroid", "새 Android 에뮬레이터"),
      hint: "Android",
      words: [
        "android emulator",
        "android",
        "avd",
        "emulator",
        "mobile",
        t("tabs.simKeywordAndroid", "안드로이드"),
        t("tabs.simKeywordEmulator", "에뮬레이터"),
        t("tabs.newAndroid", "새 Android 에뮬레이터"),
      ],
      run: () => void openEmulatorTab("android"),
    };
    if (!query || tcMatches(query, androidRow.words)) acts.push(androidRow);
  }
  if (agentRows.length === 0) await refreshAgents();
  if (stamp !== tcStamp) return;
  // Claude Agent Teams — Orca 카탈로그의 그 항목이 우리 자신의 문으로
  // 들어온다: 직접 실행된 claude에는 이 창의 팀 장비(가짜 tmux·실험
  // 플래그)가 스폰 로드에서 이미 붙으므로, 이 행은 같은 claude를 팀의
  // 이름으로 띄운다. 팀 모드를 끈 창에는 행도 없다 — 없는 것은 없는 것.
  const claudeSeat = installedAgents().find((row) => row.id === "claude");
  if (agentTeamsMode !== "off" && claudeSeat) {
    const teamsRow = {
      face: agentIcon(claudeSeat),
      label: "Claude Agent Teams",
      hint: t("tabs.launchAgent", "에이전트 실행"),
      words: [
        "claude agent teams",
        "agent teams",
        "claude teams",
        "teams",
        "team",
        t("tabs.teamsKeyword", "팀"),
        t("tabs.teamsKeywordLong", "에이전트 팀"),
      ],
      run: () => void launchPaletteAgent({ ...claudeSeat, name: "Claude Agent Teams" }),
    };
    if (!query || tcMatches(query, teamsRow.words)) acts.push(teamsRow);
  }
  for (const row of installedAgents()) {
    if (query && !tcMatches(query, [row.name, row.id])) continue;
    acts.push({
      face: agentIcon(row),
      label: row.name,
      hint: t("tabs.launchAgent", "에이전트 실행"),
      run: () => void launchPaletteAgent(row),
    });
  }
  if (query) {
    // Open tabs by their shown labels — switching is what naming one means.
    for (const held of tabs) {
      const label = tabLabel(held);
      if (!tcMatches(query, [label])) continue;
      acts.push({
        glyph: "file",
        label,
        hint: t("tabs.openTab", "열린 탭"),
        run: () => setActiveTab(held.id),
      });
      if (acts.length >= 20) break;
    }
    // Repository files, through the same door the finder asks.
    try {
      const hits = await invoke("search_files", { query });
      if (stamp !== tcStamp) return;
      for (const hit of (hits ?? []).slice(0, 4)) {
        acts.push({
          glyph: "file",
          label: basename(hit),
          hint: hit,
          run: () => openPath(hit, { preview: true }),
        });
      }
    } catch {
      // Files are one column of this palette, not its floor.
    }
  } else {
    acts.push({
      glyph: "gear",
      label: t("review.agentSettings", "에이전트 설정…"),
      hint: "",
      run: () => setSettingsOpen(true, "agents"),
    });
  }
  paint(true);
}

tcInput.addEventListener("input", () => void paintTabCreate());
tcInput.addEventListener("keydown", (event) => {
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    if (tcActions.length === 0) return;
    const step = event.key === "ArrowDown" ? 1 : tcActions.length - 1;
    tcSelected = (tcSelected + step) % tcActions.length;
    [...tcRows.children].forEach((node, at) =>
      node.classList.toggle("is-active", at === tcSelected),
    );
    return;
  }
  if (event.key === "Enter") {
    event.preventDefault();
    const chosen = tcActions[tcSelected];
    closeTabCreate("enter");
    chosen?.run();
    return;
  }
  if (event.key === "Escape") {
    event.preventDefault();
    closeTabCreate("escape");
  }
});

/* The strip's own leaf was already recorded by the click (`focusedPane`), so
 * the palette needs only its anchor: the row a choice opens into is the row
 * the `+` lives on, exactly as the old direct door behaved. */
function openTabCreate(button, road = "open") {
  tcOpenedAt = Date.now();
  setTabCreateTerminalPaintPaused(true);
  tcInput.value = "";
  tcInput.placeholder = t("tabs.createSearch", "열린 탭, 파일, agent 검색…");
  tabCreatePop.setAttribute("aria-label", tcInput.placeholder);
  void paintTabCreate();
  showModal(tabCreatePop, { animated: true, opener: button });
  const at = button.getBoundingClientRect();
  const width = tabCreatePop.getBoundingClientRect().width;
  const left = Math.min(Math.max(8, at.left), window.innerWidth - width - 8);
  tabCreatePop.style.left = `${left}px`;
  tabCreatePop.style.top = `${Math.min(at.bottom + 6, window.innerHeight - 80)}px`;
  // 닻이 0×0이면 팔레트가 타이틀바 밑에서 번쩍인다 — 그 좌표째로 일지에 남긴다.
  noteTabCreate(
    `${road} anchor=${Math.round(at.left)},${Math.round(at.bottom)} at=${Math.round(left)},`
      + `${Math.round(Math.min(at.bottom + 6, window.innerHeight - 80))}`,
  );
  // 그리고 한 박자 뒤의 두 번째 판독 — 진입은 150ms짜리라, 400ms 뒤에도
  // opacity가 0이면 애니메이션이 첫 프레임에서 멎어 있는 것이다. rAF가 아니라
  // 타이머인 이유가 곧 가설이다: 멎은 창에서는 rAF도 함께 멎는다.
  //
  // 둘째 판독(04:55)은 "opacity 1로 서 있는데 안 보인다"를 남겼다. 그럼
  // 물음은 하나로 준다: 그 픽셀의 주인이 누구인가 — elementFromPoint가
  // 팔레트 밖의 이름을 답하면 그 이름이 곧 덮개다.
  window.setTimeout(() => {
    if (tabCreatePop.hidden) return;
    const box = tabCreatePop.getBoundingClientRect();
    const owner = document.elementFromPoint(box.left + 24, box.top + 24);
    const named = owner
      ? `${owner.tagName.toLowerCase()}${owner.id ? `#${owner.id}` : ""}.${[...owner.classList].join(".")}`
      : "null";
    noteTabCreate(
      `open+400ms rect=${Math.round(box.left)},${Math.round(box.top)},`
        + `${Math.round(box.width)}x${Math.round(box.height)}`
        + ` owner=${tabCreatePop.contains(owner) ? "self" : named}`
        // 다섯 번째 실종이 온다면 제 이야기를 스스로 가르게: top layer 승격이
        // 실제로 섰는가(pop), 그리고 네이티브 브라우저 판 몇이 아직 화면을
        // 딛고 있는가(panes=서있는/전체) — 안 보이는 팔레트의 남은 두 갈래가
        // 이 두 값으로 갈린다.
        + ` pop=${tabCreatePop.matches(":popover-open") ? 1 : 0}`
        + ` panes=${[...browserSaid.values()].filter((said) => said !== "hidden").length}`
        + `/${tabs.filter((tab) => tab.kind === "browser").length}`,
    );
  }, TAB_CREATE_SETTLE_MS);
}

// 바깥 판정이 닫을 때는 그 바깥이 어디였는지도 적는다 — 01:49의 세 번은
// 일지 곁의 IME 테이프(keySink focus의 동시각)로만 터미널임을 읽어낼 수
// 있었다. 다음부터는 닫은 손가락이 제 자리를 제 이름으로 남긴다.
dismissable(
  tabCreatePop,
  (event) => {
    const hit = event?.target;
    const named = hit
      ? `${hit.tagName?.toLowerCase?.() ?? "?"}${hit.id ? `#${hit.id}` : ""}${
        hit.classList?.length ? `.${hit.classList[0]}` : ""}`
      : "";
    closeTabCreate(named ? `dismiss@${named}` : "dismiss");
  },
  ".tab-new",
  // The pane's strip is not a window drag surface, but a near miss beside its
  // ＋ still isn't an outside click. Keep the palette open on that press.
  (event) => {
    const strip = event?.target instanceof Element && event.target.id === "tabstrip"
      ? event.target
      : null;
    const add = strip?.querySelector(".tab-new");
    if (!add) return false;
    const box = add.getBoundingClientRect();
    return (
      event.clientX >= box.left - GRIP_MISS_SLOP && event.clientX <= box.right + GRIP_MISS_SLOP
      && event.clientY >= box.top - GRIP_MISS_SLOP && event.clientY <= box.bottom + GRIP_MISS_SLOP
    );
  },
);

/* ---- the terminal's right-click menu ----
 *
 * Orca's `TerminalContextMenu`: copy and paste with their chords, the
 * quick-commands submenu, then the pane verbs this window has. What is
 * missing here is missing on purpose and ledgered — session forking and
 * pane titles are features this window does not have yet, and a menu row
 * that goes nowhere is worse than no row. */

const termMenu = el("term-menu");
const termMenuSub = el("term-menu-sub");
let menuTerm = null;

function closeTermMenu() {
  closing(termMenu);
  termMenuSub.hidden = true;
  menuTerm = null;
}

/* One menu row, for whichever menu asked for it.
 *
 * `close` is which popover this row belongs to — the terminal menu when
 * nobody says otherwise, because that is the menu this row was written for.
 * A second menu reusing the anatomy has to be able to say so, or picking one
 * of its rows dismisses a surface that was never open. */
function menuRow(host, { said, glyph, chord, run, disabled, badge, close }) {
  const pick = document.createElement("button");
  pick.className = "note-pop-row term-menu-row";
  pick.type = "button";
  pick.disabled = Boolean(disabled);
  if (glyph) pick.innerHTML = icon(glyph);
  const name = document.createElement("span");
  name.className = "note-pop-name";
  name.textContent = said;
  pick.appendChild(name);
  if (badge) {
    const tag = document.createElement("span");
    tag.className = "term-menu-chord";
    tag.textContent = badge;
    pick.appendChild(tag);
  } else if (chord) {
    const keys = document.createElement("span");
    keys.className = "term-menu-chord";
    keys.textContent = chord;
    pick.appendChild(keys);
  }
  pick.addEventListener("click", () => {
    (close ?? closeTermMenu)();
    run();
  });
  host.appendChild(pick);
  return pick;
}

function chordSaid(actionId, fallback) {
  const chords = chordsForId(actionId);
  return chords.length > 0 ? chordLabel(chords[0]) : fallback;
}

/* The submenu, beside its parent row: the checkout's commands under the
 * project's name, the global ones under `전역`, and the composer door. */
async function openQuickCommands(anchor, term) {
  let rows = [];
  try {
    rows = (await invoke("list_quick_commands")) ?? [];
  } catch {
    rows = [];
  }
  const host = el("term-menu-sub-body");
  host.replaceChildren();
  const label = (said) => {
    const line = document.createElement("div");
    line.className = "note-pop-label";
    line.textContent = said;
    host.appendChild(line);
  };
  const runRow = (command) => {
    const spec = command.agent ? agentRows.find((one) => one.id === command.agent) : null;
    const pick = document.createElement("button");
    pick.className = "note-pop-row term-menu-row";
    pick.type = "button";
    if (spec) pick.appendChild(agentIcon(spec));
    else pick.innerHTML = icon("play");
    const name = document.createElement("span");
    name.className = "note-pop-name";
    name.textContent = command.label;
    pick.appendChild(name);
    // A command that stops short of Enter is a template — Orca badges it.
    if (!command.agent && !command.append_enter) {
      const tag = document.createElement("span");
      tag.className = "term-menu-chord";
      tag.textContent = t("quick.insert", "입력만");
      pick.appendChild(tag);
    }
    pick.addEventListener("click", () => {
      closeTermMenu();
      runQuickCommand(command, term);
    });
    // The way out. Shown on hover like every quiet row control; it deletes
    // the SAVED command, so it asks the backend and redraws the submenu from
    // the answer rather than trusting its own memory of the list.
    const drop = document.createElement("button");
    drop.className = "term-menu-drop";
    drop.type = "button";
    drop.dataset.tip = t("quick.delete", "빠른 명령 삭제");
    drop.setAttribute("aria-label", drop.dataset.tip);
    drop.innerHTML = icon("trash");
    drop.addEventListener("click", async (event) => {
      // The row runs the command; the trash must not run it on the way out.
      event.stopPropagation();
      try {
        await invoke("delete_quick_command", { id: command.id }, { hand: handNow() });
      } catch (error) {
        showError(error);
        return;
      }
      await openQuickCommands(anchor, term);
    });
    pick.appendChild(drop);
    host.appendChild(pick);
  };
  // "이 프로젝트"는 프로젝트다 — 서 있는 워크트리가 아니라. 명령의 자리도
  // 지금 자리도 저마다의 프로젝트 본체로 올려 세워 비교한다: 워크트리에서
  // 저장한 명령이 본체와 형제 워크트리에서도 서고, 본체 경로로 적힌 명령은
  // 워크트리 안에서도 선다. 워크트리 경로 정확일치는 명령을 그 워크트리에
  // 가뒀고, 걷힌 워크트리에 적힌 명령은 설정에는 있는데 메뉴 어디에도 다시
  // 서지 못했다 (라이브 보고 2026-08-26 "설정에 있는 빠른 명령이 오른쪽
  // 버튼 눌러도 나오지 않는"). 카탈로그가 모르는 자리는 적힌 그대로
  // 비교한다 — 지어낸 소속보다 낫다.
  const projectPathOf = (path) => projectOfWorktree(path)?.path ?? path;
  const home = activeWorktreePath ? projectPathOf(activeWorktreePath) : null;
  // With no checkout open there IS no "this project" group — and matching
  // null against null must not drag every global command into it twice.
  const mine = home
    ? rows.filter((one) => one.workspace != null && projectPathOf(one.workspace) === home)
    : [];
  const global = rows.filter((one) => one.workspace == null);
  // Every command the settings pane lists stands here too. A command saved
  // for another project (or a checkout that has since been reclaimed) used
  // to fall through both groups above and vanish from every menu while the
  // settings list still showed it ("설정창에 설정된게 오른쪽 버튼눌러도 표시
  // 안되는", 2026-09-15). Those stand under their own project's name, after
  // this project's and the global ones — the body runs the same either way.
  const elsewhere = new Map();
  for (const one of rows) {
    if (one.workspace == null || (home && projectPathOf(one.workspace) === home)) continue;
    const place = projectPathOf(one.workspace);
    if (!elsewhere.has(place)) elsewhere.set(place, []);
    elsewhere.get(place).push(one);
  }
  if (mine.length === 0 && global.length === 0 && elsewhere.size === 0) {
    const none = document.createElement("div");
    none.className = "note-pop-none";
    none.textContent = t("quick.none", "등록된 빠른 명령이 없습니다");
    host.appendChild(none);
  } else {
    if (mine.length > 0) {
      // 무리의 이름도 프로젝트의 것 — 워크트리 폴더명이 아니라.
      label(
        projectOfWorktree(activeWorktreePath)?.name
          ?? (basename(home ?? "") || t("quick.thisProject", "이 프로젝트")),
      );
      mine.forEach(runRow);
    }
    if (global.length > 0) {
      if (mine.length > 0 || elsewhere.size > 0) label(t("quick.everywhere", "모든 프로젝트"));
      global.forEach(runRow);
    }
    for (const [place, held] of elsewhere) {
      label(projectOfWorktree(place)?.name ?? basename(place));
      held.forEach(runRow);
    }
  }
  const rule = document.createElement("div");
  rule.className = "note-pop-rule";
  host.appendChild(rule);
  menuRow(host, {
    said: t("quick.add", "빠른 명령 추가"),
    glyph: "plus",
    run: () => openQuickCommandEditor(term),
  });
  termMenuSub.hidden = false;
  const at = anchor.getBoundingClientRect();
  const wide = termMenuSub.getBoundingClientRect().width;
  const left = at.right + wide + 8 <= window.innerWidth ? at.right + 2 : at.left - wide - 2;
  termMenuSub.style.left = `${Math.max(8, left)}px`;
  termMenuSub.style.top = `${Math.min(at.top, window.innerHeight - 240)}px`;
}

function runQuickCommand(command, term) {
  if (command.agent) {
    // A prompt for an agent starts one, the prompt riding the launch — the
    // same road the notes menu takes, plus the one fact only this road has:
    // this menu belongs to a pane, so the agent it starts was started BY that
    // pane. That is what the board's subagent tree is drawn from, and it is
    // recorded at the launch because after it there is nothing left to say
    // which of two running agents came first.
    launchAgentTab({
      agent: command.agent,
      prompt: command.body,
      rows: 24,
      cols: 96,
      parent: term,
    })
      .then((opened) => {
        const spec = agentRows.find((one) => one.id === command.agent);
        mountTermTab(opened, { agent: spec?.name ?? command.agent });
      })
      .catch(showError);
    return;
  }
  const text = command.append_enter ? `${command.body}\r` : command.body;
  invoke("term_text", { term, text }).catch(showError);
}

function openTermMenu(x, y, term) {
  menuTerm = term;
  const host = el("term-menu-body");
  host.replaceChildren();
  // This pane's own selection, from the grid model — a right-click elsewhere
  // in the pane does not collapse it the way the browser's used to, and
  // another pane's selection is not this menu's to copy.
  const key = `term:${term}`;
  menuRow(host, {
    said: t("terminal.copy", "복사"),
    glyph: "copy",
    chord: chordLabel("mod+c"),
    disabled: !terminalSelectionStands(key),
    run: () => void copyTerminalSelection(key),
  });
  menuRow(host, {
    said: t("terminal.paste", "붙여넣기"),
    glyph: "clipboard",
    chord: chordLabel("mod+v"),
    run: () => void pasteClipboardAt({ kind: "term", term, key: `term:${term}` }),
  });
  const quick = menuRow(host, {
    said: t("quick.title", "빠른 명령"),
    glyph: "play",
    badge: "▸",
    run: () => {},
  });
  quick.addEventListener("pointerenter", () => openQuickCommands(quick, term));
  quick.addEventListener("click", (event) => {
    event.stopImmediatePropagation();
    openQuickCommands(quick, term);
  });
  // Only where a conversation lives — Orca's menu draws this row behind the
  // same predicate its pane header uses (`canContinueAgentSessionInNewSession`),
  // and a row that could only toast "no context" teaches nothing by being there.
  const menuTab = currentTab();
  if (menuTab?.kind === "term" && paneHoldsAgent(menuTab, term)) {
    menuRow(host, {
      said: t("continue.continueInNewSession", "새 세션에서 계속…"),
      glyph: "message-plus",
      run: () => void openContinueDialog(menuTab, term),
    });
  }
  const rule = document.createElement("div");
  rule.className = "note-pop-rule";
  host.appendChild(rule);
  menuRow(host, {
    said: t("terminal.splitRight", "터미널 오른쪽으로 분할"),
    glyph: "columns",
    chord: chordSaid("terminal.splitRight", chordLabel("mod+d")),
    run: () => splitActivePane("vertical"),
  });
  menuRow(host, {
    said: t("terminal.splitDown", "터미널 아래로 분할"),
    glyph: "rows",
    chord: chordSaid("terminal.splitDown", chordLabel("mod+shift+d")),
    run: () => splitActivePane("horizontal"),
  });
  // The two pane-shape verbs, shown only when there is a shape to change.
  // Orca hides them rather than disabling them: a row that can never do
  // anything on a single-pane tab is a row that teaches nothing by being
  // there. Two tests rather than one, because Orca asks two — equalize also
  // goes away while a pane is expanded, since the ratios it would even out
  // are not the ones on screen.
  const tab = currentTab();
  if (canEqualizePanes(tab)) {
    menuRow(host, {
      said: t("terminal.equalize", "페인 크기 균등"),
      glyph: "columns",
      run: () => equalizeActivePanes(tab),
    });
  }
  if (canExpandPane(tab)) {
    menuRow(host, {
      said:
        expandedPaneOf(tab) === term
          ? t("terminal.collapsePane", "페인 접기")
          : t("terminal.expandPane", "페인 펼치기"),
      glyph: "rows",
      run: () => togglePaneExpanded(tab, term),
    });
  }
  const shape = document.createElement("div");
  shape.className = "note-pop-rule";
  host.appendChild(shape);
  menuRow(host, {
    said: t("terminal.setTitle", "이름 지정…"),
    glyph: "pencil",
    run: () => {
      if (tab) startPaneRename(tab, term);
    },
  });
  if (tab && paneTitleOf(tab, term)) {
    menuRow(host, {
      said: t("terminal.clearPaneTitle", "페인 이름 지우기"),
      glyph: "trash",
      run: () => clearPaneTitle(tab, term),
    });
  }
  // The shell's id, for the person who needs to name this pane to something
  // outside the window — a log line, a `kill`, a bug report. Orca offers both
  // a terminal id and a pane id; ours are the same number, because a leaf owns
  // exactly one pty and a second identifier would be a second name for it.
  menuRow(host, {
    said: t("terminal.copyId", "터미널 ID 복사"),
    glyph: "copy",
    run: () => void clipboardText.write(String(term)),
  });
  if (paneAgents.has(term) || paneSessions.has(term)) {
    menuRow(host, {
      said: t("coordinator.title", "코디네이터와 인계"), glyph: "orbit",
      run: () => void openCoordinatorPanel(term),
    });
  }
  const tail = document.createElement("div");
  tail.className = "note-pop-rule";
  host.appendChild(tail);
  menuRow(host, {
    said: t("terminal.closePane", "페인 닫기"),
    glyph: "x",
    chord: chordSaid("tab.close", chordLabel("mod+w")),
    run: () => {
      if (!closeActivePane()) closeTab(currentTab()?.id);
    },
  });
  const clearing = document.createElement("div");
  clearing.className = "note-pop-rule";
  host.appendChild(clearing);
  menuRow(host, {
    said: t("terminal.clear", "화면 지우기"),
    glyph: "ban",
    chord: "\u2303L",
    // ⌃L to the shell, which owns its own screen — the window clearing a
    // buffer a child is drawing would fight it.
    run: () => invoke("term_text", { term, text: "\u000c" }).catch(showError),
  });
  showing(termMenu);
  termMenuSub.hidden = true;
  const wide = termMenu.getBoundingClientRect().width;
  const tall = termMenu.getBoundingClientRect().height;
  termMenu.style.left = `${Math.min(x, window.innerWidth - wide - 8)}px`;
  termMenu.style.top = `${Math.min(y, window.innerHeight - tall - 8)}px`;
}

document.addEventListener("contextmenu", (event) => {
  const named = event.target.closest?.("[data-term]");
  const tab = currentTab();
  if (!named || tab?.kind !== "term") return;
  event.preventDefault();
  // A conversation's row names a terminal too, and the menu it opened closed the pane on the stage instead.
  const slot = named.closest(".pane-slot[data-term]");
  if (!slot) return;
  const term = Number(slot.dataset.term);
  // The clicked pane becomes the active one, so the pane verbs act on what
  // was pointed at — a menu acting on a different pane is a misfire.
  if (tab.activePane !== term) {
    tab.activePane = term;
    renderPanes(tab);
  }
  openTermMenu(event.clientX, event.clientY, term);
});

dismissable(termMenu, closeTermMenu, termMenuSub);
