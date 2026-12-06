/* ---- 브라우저 탭 (1-fy) --------------------------------------------------
 *
 * Orca's browser tab (`BrowserPane`, unsaved-close-queue-BHrI4TA0.js): a page
 * inside the workspace, with the toolbar this window draws and a native page
 * surface the platform draws. Orca embeds a guest WebContents; ours is a
 * Tauri child webview the backend positions over the leaf — so the layout
 * below is not CSS reaching the page but this window TELLING the backend
 * where the leaf is (`browser_bounds`/`browser_shown`), every time the answer
 * changes. The page cannot reach back: it has no IPC, and everything this
 * side knows arrives as `browser:*` events. */

/* Orca's blank page is a data URL (`ORCA_BROWSER_BLANK_URL`); OURS is the
 * engine's own empty page, because Tauri refuses a `data:` root without a
 * feature flag this build does not carry (gpt-sol review of 1-fy, finding 1
 * — the mock hid it). The address bar shows it as empty either way. */
const BROWSER_BLANK_URL = "about:blank";
/* Coalesce a navigation burst into one bounded history write. */
const BROWSER_VISITS_SAVE_MS = 800;
/* The zoom figure stays long enough to confirm a key press, then yields the
 * page its full viewport again. */
const BROWSER_PAGE_ZOOM_FEEDBACK_MS = 1400;

/* The search engines Orca ships (store-BgJxB0hr.js:1306035), with its own
 * default. A settings door can pick between them later; the table is the
 * measured data either way. */
const SEARCH_ENGINE_URLS = {
  google: "https://www.google.com/search?q=",
  duckduckgo: "https://duckduckgo.com/?q=",
  bing: "https://www.bing.com/search?q=",
  kagi: "https://kagi.com/search?q=",
};

/* The words the settings select already shows, for the suggestion row. */
const SEARCH_ENGINE_NAMES = {
  google: "Google",
  duckduckgo: "DuckDuckGo",
  bing: "Bing",
  kagi: "Kagi",
};

/* Where the address bar's suggestions come from — Orca's history entries,
 * written on page-title-updated (addBrowserHistoryEntry). Session-local for
 * now: the persisted ledger is the queued half (gap doc B02 ①), and one that
 * forgets on restart still ranks this run's pages the measured way. */
const browserVisits = new Map();
let browserVisitsSaver = 0;

/* The ledger goes to disk a breath after it moves — one write per burst of
 * navigation, most recent first, bounded to what the backend keeps. */
function rememberBrowserVisits() {
  clearTimeout(browserVisitsSaver);
  browserVisitsSaver = setTimeout(() => {
    const visits = [...browserVisits.entries()]
      .map(([url, one]) => ({ url, title: one.title, count: one.count, at: one.at }))
      .sort((left, right) => right.at - left.at)
      .slice(0, 200);
    void commitSetting("browser.visits", "set_browser_visits", { visits });
  }, BROWSER_VISITS_SAVE_MS);
}

/* A web address — the only kind the visits ledger and the tab-restore record
 * carry (the backend's `set_browser_visits` keeps http/https alone; its
 * `set_browser_open_tabs` admits these plus the blank page). */
function isWebAddress(url) {
  return /^https?:/.test(url);
}

function recordBrowserVisit(url, title) {
  if (!url || !isWebAddress(url)) return;
  const held = browserVisits.get(url) ?? { title: "", count: 0, at: 0 };
  browserVisits.set(url, {
    title: title || held.title,
    count: held.count + 1,
    at: Date.now(),
  });
  rememberBrowserVisits();
}

/* The list's whole law lives here, apart from the paint — Orca keeps the
 * same split (browser-address-bar-suggestions.ts holds the rows, the bar
 * only renders and arrows them). */
const BROWSER_SUGGEST_MAX_ROWS = 8; // browser-address-bar-suggestions.ts:13
const BROWSER_SUGGEST_QUERY_MAX_BYTES = 2 * 1024; // browser-address-bar-suggestions.ts:14

/* Orca's ranking, verbatim (scoreBrowserAddressBarSuggestion, :32-52): a
 * query in neither url nor title is a refusal; a url that starts with the
 * query — bare or behind https:// — earns 100; the visit count counts up
 * to 50; and up to 24 fade with each hour since the last visit. */
function scoreBrowserSuggestion(url, entry, said) {
  const lowerUrl = url.toLowerCase();
  const lowerTitle = (entry.title ?? "").toLowerCase();
  if (!lowerUrl.includes(said) && !lowerTitle.includes(said)) return -1;
  let score = 0;
  if (lowerUrl.startsWith(said) || lowerUrl.startsWith("https://" + said)) score += 100;
  score += Math.min(entry.count, 50);
  score += Math.max(0, 24 - (Date.now() - entry.at) / 3_600_000);
  return score;
}

/* The first row acts for the typed words themselves: a query gets the
 * engine's row, an address gets its normalized self. A scheme the ladder
 * refuses makes no synthetic row — the submit path's validation error must
 * answer, not a row that would hand the raw string to the pane
 * (browser-address-bar-suggestions.ts:91-122). */
function browserSuggestTopAction(needle) {
  if (looksLikeSearchQuery(needle)) {
    const engine = SEARCH_ENGINE_NAMES[browserPrefs.search_engine] ?? SEARCH_ENGINE_NAMES.google;
    return {
      kind: "search",
      url: searchUrlOf(needle),
      title: needle,
      subtitle: t("browser.suggest.search", "{{engine}} 검색", { engine }),
    };
  }
  const spoken = navigableUrlOf(needle);
  return spoken === null ? null : { kind: "open", url: spoken, title: needle };
}

/* Orca's buildBrowserAddressBarSuggestions, whole (:65-134): a query past
 * 2 KiB suppresses the list; an empty bar — or a blank page's address —
 * offers the most recent visits with no search row; otherwise the top
 * action leads at most seven ranked history rows, unless its url
 * duplicates one of them, in which case the history row keeps the spot —
 * it gives Enter the same target while showing real page metadata.
 *
 * The tab's profile's imported bookmarks (t-79331 ④) rank beside the visits
 * on the same law: a bookmark has no visits and no last visit, so only a url
 * that starts with the query lifts one, and a bookmark the history already
 * holds stays one history row that wears the bookmark's mark. */
function browserSuggestions(value, bookmarks = []) {
  if (new TextEncoder().encode(value).length > BROWSER_SUGGEST_QUERY_MAX_BYTES) return [];
  const needle = value.trim();
  if (needle === "" || needle === "about:blank" || needle.startsWith("data:")) {
    return [...browserVisits.entries()]
      .sort((left, right) => right[1].at - left[1].at)
      .slice(0, BROWSER_SUGGEST_MAX_ROWS)
      .map(([url, entry]) => ({ kind: "visit", url, title: entry.title }));
  }
  const said = needle.toLowerCase();
  const marked = new Set(bookmarks.map((one) => one.url));
  const visited = [...browserVisits.entries()]
    .map(([url, entry]) => ({
      kind: marked.has(url) ? "bookmark" : "visit",
      url,
      title: entry.title,
      score: scoreBrowserSuggestion(url, entry, said),
    }));
  const unvisited = bookmarks
    .filter((one) => !browserVisits.has(one.url))
    .map((one) => ({
      kind: "bookmark",
      url: one.url,
      title: one.title,
      score: scoreBrowserSuggestion(one.url, { title: one.title, count: 0, at: 0 }, said),
    }));
  const history = [...visited, ...unvisited]
    .filter((one) => one.score >= 0)
    .sort((left, right) => right.score - left.score)
    .slice(0, BROWSER_SUGGEST_MAX_ROWS - 1)
    .map(({ kind, url, title }) => ({ kind, url, title }));
  const top = browserSuggestTopAction(needle);
  if (top === null || history.some((one) => one.url === top.url)) return history;
  return [top, ...history];
}
let browserPrefs = {
  home_page: "",
  search_engine: "google",
  restore_tabs: false,
  open_links_in_app: false,
  open_links_in_app_modifier_inverts: false,
  terminal_link_action_popover: true,
  default_zoom_level: 0,
  open_tabs: [],
  visits: [],
  user_agents: [],
};
let browserZoomSpec = null;

/* 크기만으로는 데스크톱 사이트가 좁게 접힐 뿐이다 — 판의 독자를 아이폰으로
 * 세워야 모바일 사이트가 온다(사실 문자열). 팔레트의 에뮬레이터 문과 탭
 * 복원(1-g25)이 같은 독자를 쓴다. */
const MOBILE_EMULATOR_UA =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

/* 프로필은 자기 쿠키 단지다(1-g26): 백엔드가 이름·id를 지니고, 판은 태어날
 * 때 그 id의 데이터 스토어에 든다. 기본은 id 없음 — 늘 쓰던 공용 단지. */
/* 기계가 답한 시뮬레이터 목록의 캐시 — 팔레트를 여는 손보다 xcrun이 느리다.
 * null이면 아직 안 물어본 것; 실패는 빈 목록(행이 안 선다). */
let mobileEmulators = null;
let androidEmulators = null;

let browserProfiles = [];
/* 새 탭이 입는 기본 프로필의 id, 그리고 지금 쿠키를 읽고 있는 프로필의 id.
 * 둘 다 목록에서 파생되지만 목록 밖에서도 읽히므로(새 탭 여는 손, 카드 스핀)
 * 창 전역으로 든다 — refreshBrowserProfiles가 목록과 함께 늘 갱신한다. */
let browserDefaultProfileId = null;
let browserImportingId = null;
async function refreshBrowserProfiles() {
  try {
    browserProfiles = (await invoke("browser_profiles", {})) ?? [];
  } catch {
    browserProfiles = [];
  }
  browserDefaultProfileId = browserProfiles.find((one) => one.isDefault)?.id ?? null;
}
void refreshBrowserProfiles();

/* Orca's address classification, verbatim (store-BgJxB0hr.js:1305691-):
 * dev addresses get http, paths get file, everything with a scheme is taken
 * at its word, and what is left is a search or a bare host. */
const LOCAL_ADDRESS_PATTERN = /^(?:localhost|127(?:\.\d{1,3}){3}|0\.0\.0\.0|\[[0-9a-f:]+\])(?::\d+)?(?:[/?#].*)?$/i;
const LOOKS_LIKE_URL_PATTERN = /^[^\s]+\.[a-z]{2,}(\/.*)?$/i;
const WINDOWS_ABSOLUTE_PATH_PATTERN = /^[A-Za-z]:[\\/].*$/;
const WINDOWS_UNC_PATH_PATTERN = /^\\\\[^\s\\/]+[\\/][^\\/]+(?:[\\/].*)?$/;
const UNIX_ABSOLUTE_PATH_PATTERN = /^\/.*$/;

/* A space is a search; a dot or a colon without one is an address. Orca's
 * `looksLikeSearchQuery` exactly. */
function looksLikeSearchQuery(input) {
  if (input.includes(" ")) return true;
  if (LOOKS_LIKE_URL_PATTERN.test(input)) return false;
  if (input.includes(".") || input.includes(":")) return false;
  return true;
}

/* The engine's answer page for the words — Orca's `buildSearchUrl`, the
 * engine defaulted the same way the navigation ladder defaults it. */
function searchUrlOf(query) {
  const search = SEARCH_ENGINE_URLS[browserPrefs.search_engine] ?? SEARCH_ENGINE_URLS.google;
  return search + encodeURIComponent(query);
}

/* An absolute path as a file URL — the drive letter kept bare, every other
 * segment encoded (Orca's `absolutePathToFileUrl`). */
function pathAsFileUrl(filePath) {
  const normalized = filePath.replaceAll("\\", "/");
  const segments = normalized.split("/").map((segment, index) => {
    if (index === 0 && /^[A-Za-z]:$/.test(segment)) return segment;
    return encodeURIComponent(segment);
  });
  const joined = segments.join("/");
  return normalized.startsWith("/") ? "file://" + joined : "file:///" + joined;
}

function uncPathAsFileUrl(filePath) {
  const [host, ...rest] = filePath.replaceAll("\\", "/").replace(/^\/+/, "").split("/");
  return "file://" + host + "/" + rest.map(encodeURIComponent).join("/");
}

/* What the address bar's words mean — Orca's `normalizeBrowserNavigationUrl`
 * with search always on, engine defaulted. `null` means the words mean
 * nothing navigable (a scheme this window does not browse). */
function navigableUrlOf(raw) {
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed === "about:blank" || trimmed === "data:text/html,") {
    return BROWSER_BLANK_URL;
  }
  if (LOCAL_ADDRESS_PATTERN.test(trimmed)) {
    try {
      return new URL("http://" + trimmed).toString();
    } catch {
      /* not an address after all — fall through to the ladder below */
    }
  }
  if (WINDOWS_UNC_PATH_PATTERN.test(trimmed)) return uncPathAsFileUrl(trimmed);
  if (UNIX_ABSOLUTE_PATH_PATTERN.test(trimmed) || WINDOWS_ABSOLUTE_PATH_PATTERN.test(trimmed)) {
    return pathAsFileUrl(trimmed);
  }
  try {
    const parsed = new URL(trimmed);
    const spoken = parsed.protocol;
    return spoken === "http:" || spoken === "https:" || spoken === "file:" ? parsed.toString() : null;
  } catch {
    try {
      const withScheme = new URL("https://" + trimmed);
      if (!looksLikeSearchQuery(trimmed)) return withScheme.toString();
    } catch {
      /* not even with a scheme in front — a search, then */
    }
    return searchUrlOf(trimmed);
  }
}

/* What the "open in default browser" button may hand the system — Orca's
 * `normalizeExternalBrowserUrl`: never a local file, never the blank page. */
function externalBrowserUrl(raw) {
  const said = navigableUrlOf(raw ?? "");
  if (said === null || said === BROWSER_BLANK_URL) return null;
  if (said.startsWith("file:")) return null;
  return said;
}

/* Orca stores logarithmic half-step levels, not rounded percentages. Rust
 * owns the measured bounds and scale base; this window only projects that
 * spec into the factors Tauri's guest pane accepts. */
function browserZoomContract() {
  if (browserZoomSpec === null || typeof browserZoomSpec !== "object") return null;
  const contract = {
    min: Number(browserZoomSpec.min_level),
    max: Number(browserZoomSpec.max_level),
    step: Number(browserZoomSpec.step),
    defaultLevel: Number(browserZoomSpec.default_level),
    scaleBase: Number(browserZoomSpec.scale_base),
  };
  if (
    !Object.values(contract).every(Number.isFinite)
    || contract.step <= 0
    || contract.max < contract.min
    || contract.scaleBase <= 0
  ) return null;
  return contract;
}

function normalizeBrowserZoomLevel(level) {
  const contract = browserZoomContract();
  if (contract === null) return null;
  const numeric = Number(level);
  const wanted = Number.isFinite(numeric) ? numeric : contract.defaultLevel;
  const rounded = Math.round(wanted / contract.step) * contract.step;
  return Math.min(contract.max, Math.max(contract.min, rounded));
}

function browserZoomLevels() {
  const contract = browserZoomContract();
  if (contract === null) return [];
  const count = Math.round((contract.max - contract.min) / contract.step);
  return Array.from({ length: count + 1 }, (_, index) =>
    normalizeBrowserZoomLevel(contract.min + index * contract.step));
}

function browserZoomTarget(level) {
  const contract = browserZoomContract();
  const normalized = normalizeBrowserZoomLevel(level);
  if (contract === null || normalized === null) return null;
  return {
    level: normalized,
    scale: Math.pow(contract.scaleBase, normalized),
  };
}

function browserZoomPercent(level) {
  const target = browserZoomTarget(level);
  return target === null ? "" : String(Math.round(target.scale * 100)) + "%";
}

/* Orca's `scope: "browser"` as a question this window can ask: the front
 * tab is a browser AND nothing stands in front of the page. Both halves
 * matter — a chord aimed at a page nobody can see steers a hidden surface.
 *
 * The keyboard's question, which is not the picture's: a menu on its way out
 * is drawn for `--motion-fast` more and the page stays hidden under it, but
 * the person has already left it. A chord pressed in that time was nobody's —
 * ⌘R did nothing, and the zoom router gave ⌘= to the whole window's scale,
 * which is written to the settings (Codex review t-130464, 2026-11-25). */
function browserChordScope() {
  return currentTab()?.kind === "browser" && !browserCovered({ leavingMenu: false });
}

/* One rung up, one rung down, or back to the configured default — from
 * whatever the tab holds now, snapped to the nearest measured level first. */
/* "144%" for BROWSER_PAGE_ZOOM_FEEDBACK_MS = 1400ms (measured), then gone —
 * a zoom with no answer leaves the person counting presses. */
function sayBrowserZoom(tab, level) {
  const note = docHost(tab.pane, "browser")?.querySelector(".browser-zoom-note");
  if (!note) return;
  note.textContent = browserZoomPercent(level);
  note.hidden = false;
  clearTimeout(note._fade);
  note._fade = setTimeout(() => {
    note.hidden = true;
  }, BROWSER_PAGE_ZOOM_FEEDBACK_MS);
}

function browserZoomStep(tab, direction) {
  if (!browserWorkspaceCanControl(tab)) return;
  const levels = browserZoomLevels();
  const configured = browserZoomTarget(browserPrefs.default_zoom_level);
  if (levels.length === 0 || configured === null) return;
  const priorLevel = tab.zoomLevel;
  const priorScale = tab.zoom;
  const heldScale = Number.isFinite(priorScale) ? priorScale : configured.scale;
  const heldLevel = Number.isFinite(priorLevel)
    ? normalizeBrowserZoomLevel(priorLevel)
    : levels.reduce((best, level) => {
      const bestScale = browserZoomTarget(best)?.scale ?? configured.scale;
      const candidateScale = browserZoomTarget(level)?.scale ?? configured.scale;
      return Math.abs(candidateScale - heldScale) < Math.abs(bestScale - heldScale) ? level : best;
    }, levels[0]);
  const at = levels.indexOf(heldLevel);
  const nextLevel = direction === 0
    ? configured.level
    : levels[Math.min(levels.length - 1, Math.max(0, at + direction))];
  const next = browserZoomTarget(nextLevel);
  if (next === null || (next.level === heldLevel && next.scale === heldScale)) return;
  tab.zoomLevel = next.level;
  tab.zoom = next.scale;
  sayBrowserZoom(tab, next.level);
  // A refusal rolls the optimism back — a `tab.zoom` the pane never took
  // would make the NEXT step compute from a rung nobody is on, and a reset
  // that failed once could never be retried (`next === held` short-circuit).
  invoke("browser_zoom", browserWorkspaceArgs(tab, { scale: next.scale })).catch(() => {
    if (tab.zoomLevel !== next.level || tab.zoom !== next.scale) return;
    if (priorLevel === undefined) delete tab.zoomLevel;
    else tab.zoomLevel = priorLevel;
    if (priorScale === undefined) delete tab.zoom;
    else tab.zoom = priorScale;
  });
}

/* The geometry each pane was last told, so a repaint that moved nothing costs
 * no IPC — ResizeObserver and the stage both call in whenever anything
 * breathes. Cleared in `dropTab`, counted by the leak check. */
const browserSaid = new Map();

/* What a page said before its tab existed. `add_child` starts loading while
 * the open command is still in flight, so a fast page's nav/title events can
 * beat `openTab` (review finding 9) — they wait here, keyed by label, and
 * the open drains them. Bounded by in-flight opens; emptied on drain and on
 * `dropTab`. */
const browserEarly = new Map();

/* Hosts whose toolbar is wired. A WeakSet rather than a flag on the node:
 * `docHost` clones the template for a second leaf, and a clone carries the
 * flag it must not carry — listeners do not survive `cloneNode`. */
const browserWired = new WeakSet();

const browserBodyWatch = new ResizeObserver(() => syncBrowserPanes());

const BROWSER_WORKSPACE_CAPTURE_MS = 1000;
/* A watch whose capture misses keeps its last frame and tries again on its own
 * (t-66513): a second after the first miss, then twice as long each time, five
 * seconds at most, for as long as the person watches. The note says so only
 * once the misses have run five seconds without a frame. */
const BROWSER_WORKSPACE_RETRY_MAX_MS = 5000;
const BROWSER_WORKSPACE_NOTICE_MS = 5000;
const BROWSER_WORKSPACE_FRAME_MAX_BYTES = 32 * 1024 * 1024;
const BROWSER_WORKSPACE_MODES = new Set(["agent", "pausing", "paused", "human"]);
/* Each action's words come from the catalog (`browser.workspace.<name>Action`); the Korean
 * fallback sits inside its own t() so no label reaches the window as a hardcoded string. */
const BROWSER_WORKSPACE_ACTION_WORDS = {
  watch: () => t("browser.workspace.watchAction", "지금 보기"),
  collapse: () => t("browser.workspace.collapseAction", "원래 창으로 접기"),
  pause: () => t("browser.workspace.pauseAction", "일시정지"),
  human: () => t("browser.workspace.humanAction", "내가 조작"),
  agent: () => t("browser.workspace.agentAction", "다시 맡기기"),
  refresh: () => t("browser.workspace.refreshAction", "상태 다시 확인"),
};
const BROWSER_WORKSPACE_ACTIONS = Object.keys(BROWSER_WORKSPACE_ACTION_WORDS);
let browserWorkspaceCaptureTimer = 0;
let browserWorkspaceCaptureBusy = false;
let browserWorkspaceCaptureAt = -Infinity;
let browserWorkspaceCaptureTarget = null;
let browserWorkspaceCaptureHost = null;
let browserWorkspaceCaptureRevision = null;
let browserWorkspaceCaptureEpoch = 0;
/* The watched tab's misses in a row, when the first of them came, and the
 * timer that raises the note five seconds after it (t-66513). */
let browserWorkspaceCaptureMisses = 0;
let browserWorkspaceCaptureMissedAt = null;
let browserWorkspaceCaptureNoticeTimer = 0;
const browserWorkspaceOpening = new Map();

function browserWorkspaceLive(tab, label = tab?.label) {
  return tab?.kind === "browser" && tab.label === label && tabs.includes(tab);
}

function browserWorkspaceCanControl(tab) {
  return tab != null && (!tab.agentWorkspace || (
    tab.workspace?.mode === "human"
    && tab.workspaceViewing === true && !tab.workspacePending && !tab.workspaceError
  ));
}

/* Whether the person watches a work browser live (t-66513): the pane itself,
 * at the page's own frame rate, under the backend's shield — which takes every
 * click, key and scroll — rather than snapshots a second apart. A tab out of
 * the person's hands that they watch, where the backend stands the shield and
 * has not failed to since the tab's state last moved; the board pop-out holds
 * no pane to watch. */
function browserWorkspaceWatchesLive(tab) {
  return !isPopout && tab?.agentWorkspace === true && tab.workspaceViewing === true
    && tab.workspace?.liveSupported === true && tab.workspace.mode !== "human"
    && !tab.workspacePending && !tab.workspaceError && !tab.workspaceLiveError;
}

/* The shield's dress (t-66513): its tag's words in the person's language, and
 * the bytes the window paints for four tokens — the agent's working colour for
 * the border and the tag, the ground's for the tag's words, and the agent's
 * pointer with the white of its rim for the dart where the agent last pressed
 * — so the native view keeps no colour of its own. The colours are read again
 * only when the theme or the words change. */
let browserWorkspaceDress = null;
function browserWorkspaceShieldDress() {
  const says = t("browser.workspace.watchShield", "에이전트 조작 중 · 보기만");
  const theme = document.documentElement.dataset.theme ?? "";
  if (browserWorkspaceDress?.says !== says || browserWorkspaceDress.theme !== theme) {
    const style = getComputedStyle(document.documentElement);
    browserWorkspaceDress = {
      says, theme, tint: browserTokenRgb(style, "--signal-ready"), ink: browserTokenRgb(style, "--surface-abyss"),
      pointer: browserTokenRgb(style, "--agent-pointer"), rim: browserTokenRgb(style, "--ink-on-solid"),
    };
  }
  const { tint, ink, pointer, rim } = browserWorkspaceDress;
  return { says, tint, ink, pointer, rim };
}

/* A colour token's three bytes, painted on one pixel of a canvas the page keeps. */
let browserTokenPot = null;
function browserTokenRgb(style, token) {
  if (!browserTokenPot) {
    const canvas = document.createElement("canvas");
    canvas.width = 1;
    canvas.height = 1;
    browserTokenPot = canvas.getContext("2d", { willReadFrequently: true });
  }
  browserTokenPot.clearRect(0, 0, 1, 1);
  // A value the canvas cannot read leaves this one, not the last token's.
  browserTokenPot.fillStyle = "transparent";
  browserTokenPot.fillStyle = style.getPropertyValue(token).trim();
  browserTokenPot.fillRect(0, 0, 1, 1);
  const [red, green, blue] = browserTokenPot.getImageData(0, 0, 1, 1).data;
  return [red, green, blue];
}

function browserWorkspaceArgs(tab, extra = {}) {
  return {
    label: tab.label, ...extra,
    ...(tab.agentWorkspace ? { expectedRevision: tab.workspace?.revision } : {}),
  };
}

async function confirmAgentBrowserClose(label, revision) {
  if (!Number.isSafeInteger(revision) || revision < 0) return false;
  try {
    return await invoke("close_browser_pane", { label, expectedRevision: revision }) === null;
  } catch {
    return false;
  }
}

async function discardBrowserOpen(label, managed, revision = null) {
  if (managed) return confirmAgentBrowserClose(label, revision);
  await invoke("close_browser_pane", { label }).catch(() => {});
  return true;
}

async function closeAgentBrowserTab(said) {
  const label = agentPaneLabel(said?.label);
  const revision = said?.revision;
  if (label === null || !Number.isSafeInteger(revision) || revision < 0) return;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (!tab) {
    const opening = browserWorkspaceOpening.get(label);
    if (opening) opening.closeRevision = Math.max(opening.closeRevision ?? -1, revision);
    return;
  }
  if (tab.pinned) {
    tab.workspaceCloseError = "pinned";
    paintBrowserWorkspaceTab(tab);
    return;
  }
  if (tab.workspaceClosing || tab.workspacePending || (tab.agentWorkspace && tab.workspace
    && (tab.workspace.mode === "human" || tab.workspace.revision !== revision))) return;
  const token = {};
  tab.workspaceClosing = token;
  tab.workspaceCloseError = null;
  paintBrowserWorkspaceTab(tab);
  const closed = await confirmAgentBrowserClose(label, revision);
  if (!browserWorkspaceLive(tab, label) || tab.workspaceClosing !== token) return;
  tab.workspaceClosing = null;
  if (!closed) {
    tab.workspaceCloseError = "failed";
    paintBrowserWorkspaceTab(tab);
    return;
  }
  const host = groups.get(tab.pane)?.browserView;
  const receiver = document.activeElement;
  const preserve = receiver instanceof HTMLElement && receiver.isConnected && !host?.contains(receiver);
  dropTab(tab.id, { closed: true, nativeClosed: true });
  renderTabs();
  updateStage();
  syncBrowserPanes();
  if (preserve && receiver.isConnected && !receiver.closest("[hidden]") && document.activeElement !== receiver) receiver.focus();
}

function paintBrowserCloseNote(host, tab) {
  const note = host.querySelector(".browser-agent-close-note");
  note.hidden = !tab.workspaceClosing && !tab.workspaceCloseError;
  writeTextContent(note, tab.workspaceClosing
    ? t("browser.workspace.closePending", "탭 닫기 응답을 기다리는 중입니다…")
    : tab.workspaceCloseError === "pinned"
      ? t("browser.workspace.closePinned", "고정한 탭은 에이전트가 닫을 수 없습니다. 직접 닫아 주세요.")
      : t("browser.workspace.closeError", "탭 닫기를 확인하지 못해 탭을 유지했습니다."));
}

function browserWorkspaceOnScreen(tab) {
  const host = groups.get(tab.pane)?.browserView;
  return browserWorkspaceLive(tab) && !document.hidden && !browserCovered()
    && tab.worktree === activeWorktreePath && host && !host.hidden
    && host._browserTab === tab && activeTabIn(tab.pane)?.id === tab.id;
}

function browserWorkspaceStateOf(said, label) {
  if (!said || said.label !== label || !BROWSER_WORKSPACE_MODES.has(said.mode)
    || !Number.isSafeInteger(said.revision) || said.revision < 0
    || !Number.isSafeInteger(said.inFlight) || said.inFlight < 0
    || typeof said.needsObservation !== "boolean"
    || typeof said.snapshotSupported !== "boolean"
    || !(said.ownerTerm === null || (typeof said.ownerTerm === "string" && /^(0|[1-9]\d*)$/.test(said.ownerTerm)))
    || (said.mode === "paused" && said.inFlight !== 0)) return null;
  return {
    label, mode: said.mode, revision: said.revision,
    inFlight: said.inFlight, needsObservation: said.needsObservation,
    ownerTerm: said.ownerTerm, snapshotSupported: said.snapshotSupported,
    // The session's regrant and who lifts a pause (t-66200). A state that
    // does not say reads as off and as the person's: the bar never promises
    // that a look lifts what the backend did not say it would.
    regrant: said.regrant === true,
    resume: said.mode === "agent" ? null : said.resume === "observe" ? "observe" : "person",
    // Whether the backend stands the shield over this pane (t-66513); a state
    // that does not say is watched by snapshots.
    liveSupported: said.liveSupported === true,
  };
}

function browserWorkspaceOwnerCandidates(tab) {
  const choices = new Map();
  for (const owner of tabs) {
    if (owner.kind !== "term" || owner.worktree !== tab.worktree || owner.asleep || owner.wakeRefused) continue;
    for (const term of paneLeaves(owner.layout)) {
      const agent = paneSessions.get(term)?.agent ?? paneAgents.get(term);
      if (typeof agent !== "string" || !agent.trim() || !/^(0|[1-9]\d*)$/.test(String(term))) continue;
      let name = agent;
      try {
        const known = agentName(agent);
        if (typeof known === "string" && known) name = known;
      } catch { name = agent; }
      choices.set(String(term), {
        value: String(term),
        label: t("browser.workspace.ownerOption", "{{agent}} · 터미널 {{term}}", { agent: name, term }),
      });
    }
  }
  return [...choices.values()];
}

function browserWorkspaceAgentOwner(tab) {
  const selected = tab.workspaceOwnerChoice ?? "";
  if (selected) return browserWorkspaceOwnerCandidates(tab).some((one) => one.value === selected)
    ? { ownerTerm: selected } : null;
  return tab.workspace?.ownerTerm != null ? {} : null;
}

function paintBrowserWorkspaceOwner(host, tab) {
  const row = host.querySelector(".browser-workspace-owner");
  const owner = tab.workspace?.ownerTerm ?? null;
  const choices = browserWorkspaceOwnerCandidates(tab);
  const current = choices.find((one) => one.value === owner);
  if (tab.workspaceOwnerChoice && !choices.some((one) => one.value === tab.workspaceOwnerChoice)) tab.workspaceOwnerError = true;
  writeTextContent(row.querySelector(".browser-workspace-owner-name"), owner === null
    ? t("browser.workspace.ownerNone", "배정된 에이전트 없음")
    : t("browser.workspace.ownerCurrent", "현재 배정: {{agent}}", {
      agent: current?.label ?? t("browser.workspace.ownerTerminal", "터미널 {{term}} · 에이전트 정보 미확인", { term: owner }),
    }));
  const select = row.querySelector(".browser-workspace-owner-select");
  const rows = [{ value: "", label: owner === null
    ? t("browser.workspace.ownerChoose", "제어할 에이전트 선택")
    : t("browser.workspace.ownerKeep", "현재 배정 유지") }, ...choices];
  const signature = JSON.stringify(rows);
  if (select.dataset.choices !== signature) {
    select.replaceChildren(...rows.map((one) => {
      const option = document.createElement("option");
      option.value = one.value;
      option.textContent = one.label;
      return option;
    }));
    select.dataset.choices = signature;
  }
  select.hidden = owner !== null && !tab.workspaceOwnerEditing;
  select.disabled = !!tab.workspacePending || !tab.workspace || tab.workspace.mode === "pausing";
  select.setAttribute("aria-label", t("browser.workspace.ownerChoose", "제어할 에이전트 선택"));
  select.value = tab.workspaceOwnerChoice ?? "";
  const change = row.querySelector(".browser-workspace-owner-change");
  change.hidden = owner === null || tab.workspaceOwnerEditing === true;
  change.disabled = !!tab.workspacePending || !tab.workspace || ["agent", "pausing"].includes(tab.workspace.mode);
  writeTextContent(change, t("browser.workspace.ownerChange", "배정 변경"));
  const error = row.querySelector(".browser-workspace-owner-error");
  error.hidden = !tab.workspaceOwnerError;
  writeTextContent(error, t("browser.workspace.ownerError", "열려 있는 에이전트 터미널을 선택해 주세요."));
}

function browserWorkspaceStopTools(tab) {
  cancelBrowserRetry(tab);
  clearTimeout(tab.findTimer);
  tab.findTimer = null;
  tab.finding = false;
  tab.findLast = null;
  tab.findCount = null;
  if (tab.marking) tab.marking = null;
  if (browserGrab?.label === tab.label) stopBrowserGrab(false);
}

function paintBrowserWorkspaceTab(tab) {
  const host = groups.get(tab.pane)?.browserView;
  if (host?._browserTab === tab && !host.hidden) paintBrowserView(tab);
  else syncBrowserPanes();
  browserMenuPoll.sync();
}

function applyBrowserWorkspaceState(tab, said) {
  if (!browserWorkspaceLive(tab)) return false;
  const revision = tab.workspaceRevision ?? -1;
  if (Number.isSafeInteger(said?.revision) && said.revision < revision) return false;
  const state = browserWorkspaceStateOf(said, tab.label);
  if (!state || (state.revision === revision && tab.workspaceLastMode
    && tab.workspaceLastMode !== state.mode)) {
    if (tab.agentWorkspace) {
      tab.workspace = null;
      tab.workspaceError = "invalid";
      browserWorkspaceStopTools(tab);
    }
    return false;
  }
  tab.agentWorkspace = true;
  tab.workspace = state;
  tab.workspaceRevision = state.revision;
  tab.workspaceLastMode = state.mode;
  tab.workspaceError = null;
  // A shield that could not stand is tried again once the tab's state moved
  // (t-66513): a placement that lost a race to the revision fails only once.
  if (state.revision !== revision) tab.workspaceLiveError = false;
  if (state.revision !== revision || !browserWorkspaceCanControl(tab)) browserWorkspaceStopTools(tab);
  return true;
}

async function refreshBrowserWorkspace(tab, { keepError = false } = {}) {
  if (!browserWorkspaceLive(tab) || !tab.agentWorkspace) return;
  const token = {};
  const label = tab.label;
  const revision = tab.workspaceRevision ?? -1;
  const error = tab.workspaceError;
  tab.workspaceReading = token;
  paintBrowserWorkspaceTab(tab);
  try {
    const states = await invoke("get_browser_workspaces");
    if (!browserWorkspaceLive(tab, label) || tab.workspaceReading !== token) return;
    const matching = Array.isArray(states) ? states.filter((state) => state?.label === label) : [];
    if (matching.length !== 1) {
      if ((tab.workspaceRevision ?? -1) <= revision) {
        tab.workspace = null;
        tab.workspaceError = "unavailable";
      }
    } else {
      applyBrowserWorkspaceState(tab, matching[0]);
    }
    if (keepError && error) tab.workspaceError = error;
  } catch {
    if (!browserWorkspaceLive(tab, label) || tab.workspaceReading !== token) return;
    if ((tab.workspaceRevision ?? -1) <= revision) {
      tab.workspace = null;
      tab.workspaceError = "unavailable";
    }
  } finally {
    if (browserWorkspaceLive(tab, label) && tab.workspaceReading === token) {
      tab.workspaceReading = null;
      paintBrowserWorkspaceTab(tab);
    }
  }
}

/* Answers the state the change left, or null when it did not take — the
 * person's stop reads it to name what it paused (t-62872). `view: false`
 * leaves whether the person watches the browser as it was: the stop's pause
 * and the band's resume are not the person opening its bar. `regrant: true`
 * is the bar's own 「다시 맡기기」 (t-66200): handing the tab back, it turns
 * the session's regrant on; the band's resume hands back without it. */
async function setBrowserWorkspaceMode(tab, mode, { view = true, regrant = false } = {}) {
  if (!browserWorkspaceLive(tab) || !tab.agentWorkspace || !tab.workspace
    || tab.workspacePending || tab.workspaceError || !["agent", "paused", "human"].includes(mode)) return null;
  const owner = mode === "agent" ? browserWorkspaceAgentOwner(tab) : {};
  if (owner === null) {
    tab.workspaceOwnerError = true;
    paintBrowserWorkspaceTab(tab);
    return null;
  }
  const label = tab.label;
  const token = { revision: tab.workspace.revision, viewEpoch: tab.workspaceViewEpoch ?? 0, owner };
  tab.workspacePending = token;
  tab.workspaceError = null;
  browserWorkspaceStopTools(tab);
  paintBrowserWorkspaceTab(tab);
  try {
    await browserPlacing;
    if (!browserWorkspaceLive(tab, label) || tab.workspacePending !== token) return null;
    if (owner.ownerTerm && !browserWorkspaceOwnerCandidates(tab).some((one) => one.value === owner.ownerTerm)) {
      tab.workspaceOwnerError = true;
      return null;
    }
    const said = await invoke("set_browser_workspace_mode", {
      label, mode, expectedRevision: token.revision, ...owner,
      ...(regrant && mode === "agent" ? { regrant: true } : {}),
    });
    if (!browserWorkspaceLive(tab, label) || tab.workspacePending !== token) return null;
    const applied = applyBrowserWorkspaceState(tab, said);
    if (!applied || tab.workspace?.mode !== mode || tab.workspace.inFlight !== 0
      || (owner.ownerTerm && tab.workspace.ownerTerm !== owner.ownerTerm)) {
      tab.workspaceError = "transition";
    } else if (view && (tab.workspaceViewEpoch ?? 0) === token.viewEpoch && mode !== "paused") {
      tab.workspaceViewing = true;
    }
    if (applied && mode === "agent" && !tab.workspaceError) {
      tab.workspaceOwnerChoice = "";
      tab.workspaceOwnerEditing = false;
      tab.workspaceOwnerError = false;
    }
    return tab.workspaceError ? null : tab.workspace;
  } catch {
    if (!browserWorkspaceLive(tab, label) || tab.workspacePending !== token) return null;
    tab.workspace = null;
    tab.workspaceError = "transition";
    void refreshBrowserWorkspace(tab, { keepError: true });
    return null;
  } finally {
    if (browserWorkspaceLive(tab, label) && tab.workspacePending === token) {
      tab.workspacePending = null;
      paintBrowserWorkspaceTab(tab);
    }
  }
}

/* The person's one stop (t-62872). A stop the backend says is the person's —
 * the band's own, the desktop chord it took in, or shared desktop input
 * turned off in Settings — pauses the desktop and every work browser an agent
 * holds in this window, each by its own bar's road (`setBrowserWorkspaceMode`,
 * naming the revision the window holds), never a road of its own. While that
 * stop stands the backend refuses the agents at the work browsers' door, so
 * this walk does not race their input: it brings each bar to paused and names
 * what the stop paused. A pause the backend refuses — its revision moved under
 * it — is read again and asked again, up to `BROWSER_WORKSPACE_STOP_TRIES`
 * asks; one still in an agent's hands after them is said on the band and in
 * the panel (`browserWorkspaceStopReach`), and a closed one is let go. The
 * stop names only what its own pauses answered — each browser's label and the
 * revision its pause left, never a pause the backend made on its own meanwhile
 * — and keeps that record in the page's session under the stop's revision, so
 * a reload during the stop still knows it. The band's resume, once the
 * backend lifted the stop, gives back to the agent only those still standing
 * exactly there; one the person took by hand, or that moved since, stays as
 * it is, and one the resume must leave paused — a change of its bar still out,
 * an error, an agent being chosen for it — is counted on the band. A work
 * browser that comes into an agent's hands while the stop stands is paused
 * too, and no bar hands one to an agent meanwhile: the backend refuses the
 * agent until the band's resume, so the bar offers no hand-back and says the
 * agent waits (`paintBrowserWorkspace`). An agent's own stop, or a budget's,
 * touches no work browser, and the board pop-out holds none. Nothing here runs
 * on a clock: the stop walks again whenever a work browser's state is painted
 * (`paintBrowserWorkspaceChrome`). */
const BROWSER_WORKSPACE_STOP_TRIES = 3;
/* Where the stop's record waits out a reload of this page: one entry, the
 * stop's revision beside what it paused, taken back only by the stop of that
 * very revision. A session that keeps nothing leaves the record in memory. */
const BROWSER_WORKSPACE_STOP_KEY = "zerocode.computerStop.browsers";
let browserWorkspaceStop = null;
let browserWorkspaceStopWalking = false;
/* What the band's last resume had to leave paused of what its stop paused,
 * by label and the revision each stands at, until the next stop or the band
 * slips away. */
let browserWorkspaceStopKept = null;

function browserWorkspaceManaged(tab) {
  return tab?.kind === "browser" && tab.agentWorkspace === true && browserWorkspaceLive(tab);
}

function browserWorkspaceTabOf(label) {
  return tabs.find((tab) => browserWorkspaceManaged(tab) && tab.label === label) ?? null;
}

function browserWorkspaceHeldByStop(tab, revision) {
  return Number.isSafeInteger(revision) && browserWorkspaceManaged(tab) && tab.workspace?.mode === "paused"
    && tab.workspace.revision === revision;
}

/* The stop's record in the page's session: written whenever it moves, and
 * gone with the stop. */
function keepBrowserWorkspaceStop(stop) {
  try {
    if (stop) {
      sessionStorage.setItem(BROWSER_WORKSPACE_STOP_KEY, JSON.stringify({ revision: stop.revision, held: [...stop.held] }));
    } else {
      sessionStorage.removeItem(BROWSER_WORKSPACE_STOP_KEY);
    }
  } catch {
    // A page that keeps nothing: the record stands in memory alone.
  }
}

/* What a reload kept for the stop at `revision`: nothing for another stop. */
function keptBrowserWorkspaceStop(revision) {
  try {
    const kept = JSON.parse(sessionStorage.getItem(BROWSER_WORKSPACE_STOP_KEY) ?? "null");
    if (kept?.revision !== revision || !Array.isArray(kept.held)) return new Map();
    return new Map(kept.held.filter((entry) => Array.isArray(entry) && typeof entry[0] === "string"
      && Number.isSafeInteger(entry[1])).map(([label, paused]) => [label, paused]));
  } catch {
    return new Map();
  }
}

/* A stop of the person's, granted at the backend's `revision`. A newer stop
 * over a standing one asks again of every work browser it does not hold
 * paused — one the person handed back meanwhile included — and keeps what it
 * holds; the first stop this page hears of takes back what a reload kept of
 * it. */
function stopAgentBrowserWorkspaces(revision) {
  if (isPopout || !Number.isSafeInteger(revision)) return;
  const standing = browserWorkspaceStop;
  if (standing && revision <= standing.revision) return;
  browserWorkspaceStopKept = null;
  const stop = standing ?? {
    revision, owed: new Map(), held: keptBrowserWorkspaceStop(revision), failed: new Set(), unread: new Set(),
    seen: new Set(),
  };
  stop.revision = revision;
  stop.failed.clear();
  stop.unread.clear();
  stop.seen.clear();
  browserWorkspaceStop = stop;
  for (const tab of tabs) {
    if (!browserWorkspaceManaged(tab)) continue;
    stop.seen.add(tab);
    if (browserWorkspaceHeldByStop(tab, stop.held.get(tab.label))) continue;
    if (!stop.owed.has(tab)) stop.owed.set(tab, { tries: 0, reads: 0, asking: false });
  }
  keepBrowserWorkspaceStop(stop);
  paintBrowserWorkspaceChrome();
  paintBrowserWorkspaceBarsAfterPlacing();
}

/* The bar of each work browser in front of its pane says whether the person's
 * stop stands: what the stop changes on it is painted again when the stop
 * comes or goes, but for one whose change is still out — its own road paints
 * it when the change ends. */
function paintBrowserWorkspaceBars() {
  for (const tab of tabs) {
    if (!browserWorkspaceManaged(tab) || tab.workspacePending) continue;
    const host = groups.get(tab.pane)?.browserView;
    if (host?._browserTab === tab && !host.hidden) paintBrowserWorkspaceStopHold(host, tab);
  }
}

/* The same, once the browsers' placement in hand has gone: the stop's pauses
 * and the resume's hand-backs wait for it and then leave, and a bar painted
 * before them would make that placement measure the window again — the stop
 * would reach its work browsers later for it. */
function paintBrowserWorkspaceBarsAfterPlacing() {
  void browserPlacing.then(paintBrowserWorkspaceBars, paintBrowserWorkspaceBars);
}

/* Walk what the stop still owes: a browser in an agent's hands is paused by its
 * bar's road; one already paused or in the person's hands is not the stop's to
 * name — the backend may have paused it on its own; one mid-transition is
 * walked again once its state comes in, and one whose state the window does
 * not hold is read again first. One whose state could not be read is walked
 * again once its state does come in — a browser that opens before the backend
 * lists it, as after a reload. */
function holdBrowserWorkspacesStopped() {
  const stop = browserWorkspaceStop;
  if (!stop || browserWorkspaceStopWalking) return;
  browserWorkspaceStopWalking = true;
  try {
    for (const tab of tabs) {
      if (!browserWorkspaceManaged(tab) || stop.seen.has(tab)) continue;
      stop.seen.add(tab);
      stop.owed.set(tab, { tries: 0, reads: 0, asking: false });
    }
    for (const tab of stop.unread) {
      if (browserWorkspaceManaged(tab) && (!tab.workspace || tab.workspaceError || tab.workspacePending
        || tab.workspaceReading)) continue;
      stop.unread.delete(tab);
      if (!browserWorkspaceManaged(tab)) continue;
      stop.failed.delete(tab);
      stop.owed.set(tab, { tries: 0, reads: 0, asking: false });
    }
    for (const [tab, owed] of stop.owed) {
      if (owed.asking) continue;
      if (!browserWorkspaceManaged(tab)) {
        stop.owed.delete(tab);
        continue;
      }
      if (tab.workspacePending || tab.workspaceReading || tab.workspace?.mode === "pausing") continue;
      const mode = tab.workspaceError ? null : tab.workspace?.mode ?? null;
      if (mode === "paused" || mode === "human") {
        stop.owed.delete(tab);
      } else if (mode === "agent" ? owed.tries >= BROWSER_WORKSPACE_STOP_TRIES : owed.reads > owed.tries) {
        stop.owed.delete(tab);
        stop.failed.add(tab);
        if (mode === null) stop.unread.add(tab);
      } else {
        owed.asking = true;
        if (mode === "agent") void pauseBrowserWorkspaceForStop(tab, stop, owed);
        else void readBrowserWorkspaceForStop(tab, owed);
      }
    }
  } finally {
    browserWorkspaceStopWalking = false;
  }
}

/* One pause of the stop's own: what it answers paused is the stop's to name.
 * One that answers after the band's resume ended its stop stays paused, and
 * the band counts it. */
async function pauseBrowserWorkspaceForStop(tab, stop, owed) {
  const label = tab.label;
  owed.tries += 1;
  const said = await setBrowserWorkspaceMode(tab, "paused", { view: false });
  owed.asking = false;
  if (said?.mode === "paused" && browserWorkspaceLive(tab, label)) {
    if (browserWorkspaceStop === stop && stop.owed.get(tab) === owed) {
      stop.owed.delete(tab);
      stop.held.set(label, said.revision);
      keepBrowserWorkspaceStop(stop);
    } else if (browserWorkspaceStopKept?.stop === stop) {
      browserWorkspaceStopKept.held.set(label, said.revision);
    }
  }
  paintBrowserWorkspaceChrome();
}

async function readBrowserWorkspaceForStop(tab, owed) {
  owed.reads += 1;
  await refreshBrowserWorkspace(tab);
  owed.asking = false;
  paintBrowserWorkspaceChrome();
}

/* How many of `held` — labels and the revisions the stop's pauses left —
 * still stand paused exactly there. */
function browserWorkspaceStillHeld(held) {
  let still = 0;
  for (const [label, revision] of held ?? []) {
    if (browserWorkspaceHeldByStop(browserWorkspaceTabOf(label), revision)) still += 1;
  }
  return still;
}

/* How far the person's stop reached, for the band and the panel: the work
 * browsers it holds paused now, those it could not pause that are still not
 * paused, and those it is still pausing — or, once the band's resume ended
 * it, those the resume had to leave paused. Null when there is nothing to
 * say. */
function browserWorkspaceStopReach() {
  const stop = browserWorkspaceStop;
  if (!stop) {
    const kept = browserWorkspaceStillHeld(browserWorkspaceStopKept?.held);
    return kept > 0 ? { stopped: 0, failed: 0, pausing: 0, kept } : null;
  }
  let failed = 0;
  for (const tab of stop.failed) {
    if (browserWorkspaceManaged(tab) && !["paused", "human"].includes(tab.workspace?.mode)) failed += 1;
  }
  let pausing = 0;
  for (const tab of stop.owed.keys()) if (browserWorkspaceManaged(tab)) pausing += 1;
  return { stopped: browserWorkspaceStillHeld(stop.held), failed, pausing, kept: 0 };
}

/* The band's resume of the stop at `revision`, granted: what that stop paused
 * goes back to the agent — each work browser still paused at the revision the
 * stop left, by its bar's road, keeping whether the person watches it — and
 * the stop is over. One the person took by hand or that moved since stays as
 * it is; one with a change of its bar still out, an error, or an agent being
 * chosen for it stays paused and is counted; a newer stop of the person's
 * keeps everything. */
function resumeAgentBrowserWorkspaces(revision) {
  const stop = browserWorkspaceStop;
  if (!stop || !Number.isSafeInteger(revision) || stop.revision > revision) return;
  browserWorkspaceStop = null;
  keepBrowserWorkspaceStop(null);
  const kept = new Map();
  for (const [label, paused] of stop.held) {
    const tab = browserWorkspaceTabOf(label);
    if (!browserWorkspaceHeldByStop(tab, paused)) continue;
    if (tab.workspacePending || tab.workspaceError || tab.workspaceOwnerChoice) kept.set(label, paused);
    else void setBrowserWorkspaceMode(tab, "agent", { view: false });
  }
  const pausing = [...stop.owed.values()].some((owed) => owed.asking);
  browserWorkspaceStopKept = kept.size > 0 || pausing ? { stop, held: kept } : null;
  paintBrowserWorkspaceBarsAfterPlacing();
  paintBrowserWorkspaceChrome();
}

/* The person's stop is over without the band's resume: nothing is given back. */
function forgetAgentBrowserWorkspaceStop() {
  if (!browserWorkspaceStop) return;
  browserWorkspaceStop = null;
  keepBrowserWorkspaceStop(null);
  paintBrowserWorkspaceBars();
  paintBrowserWorkspaceChrome();
}

/* The band slipped away: what its resume left paused is said no more. */
function forgetAgentBrowserWorkspacesKept() {
  if (!browserWorkspaceStopKept) return;
  browserWorkspaceStopKept = null;
  paintBrowserWorkspaceChrome();
}

function watchBrowserWorkspace(tab, { beside = false } = {}) {
  if (!browserWorkspaceLive(tab) || !tab.agentWorkspace) return;
  const shownBefore = browserShowsBeside();
  if (beside && !browserWorkspaceOnScreen(tab)) {
    const source = currentTab();
    const priorPane = tab.pane;
    const nextPane = standBesideFocused();
    tab.workspaceReturn = { id: source?.id, pane: priorPane, viewPane: nextPane };
    if (nextPane !== null && nextPane !== tab.pane) {
      dropRecentTab(tab.pane, tab.id);
      tab.pane = nextPane;
    }
  }
  tab.workspaceViewEpoch = (tab.workspaceViewEpoch ?? 0) + 1;
  tab.workspaceViewing = true;
  // 「지금 보기」 asks for the live pane again, even after a shield that
  // could not stand (t-66513).
  tab.workspaceLiveError = false;
  setActiveTab(tab.id);
  if (beside && stageGroups().length > 1) foldAsideForBrowserBeside(shownBefore);
  paintBrowserWorkspaceTab(tab);
  if (!tab.workspace && !tab.workspaceReading) void refreshBrowserWorkspace(tab);
}

function collapseBrowserWorkspace(tab) {
  if (!browserWorkspaceLive(tab)) return;
  tab.workspaceViewEpoch = (tab.workspaceViewEpoch ?? 0) + 1;
  tab.workspaceViewing = false;
  browserWorkspaceStopTools(tab);
  const back = tab.workspaceReturn;
  tab.workspaceReturn = null;
  const live = stageGroups();
  const original = back?.id && tabs.find((one) => one.id === back.id
    && one.worktree === activeWorktreePath && live.includes(one.pane));
  const home = original ? original.pane : live.includes(back?.pane) ? back.pane
    : live.includes(tab.pane) ? tab.pane : live[0] ?? 0;
  if (back && home !== tab.pane) {
    const leaving = tab.pane;
    dropRecentTab(leaving, tab.id);
    tab.pane = home;
    if (live.includes(leaving)) collapseStageGroup(leaving);
  }
  if (original) setActiveTab(original.id);
  else {
    renderTabs();
    updateStage();
  }
  paintBrowserWorkspaceTab(tab);
}

function browserWorkspaceWords(tab) {
  if (tab.workspacePending) return t("browser.workspace.pending", "제어권을 전환하는 중입니다…");
  if (tab.workspaceError === "transition") return t("browser.workspace.transitionError", "전환을 확인하지 못했습니다. 상태를 다시 확인해 주세요.");
  if (tab.workspaceError === "placement") return t("browser.workspace.placementError", "페이지 표시를 확인하지 못했습니다. 상태를 다시 확인해 주세요.");
  if (tab.workspaceError || !tab.workspace) return tab.workspaceReading
    ? t("browser.workspace.checking", "작업 브라우저 상태를 확인하는 중입니다…")
    : t("browser.workspace.stateError", "상태를 확인할 수 없어 페이지를 숨겼습니다. 다시 확인해 주세요.");
  if (tab.workspace.mode === "pausing") return t("browser.workspace.pausing", "진행 중인 입력을 마칠 때까지 기다립니다…");
  if (tab.workspace.mode === "paused") return tab.workspace.resume === "observe"
    ? t("browser.workspace.pausedObserve", "작업 일시정지 · 에이전트가 새로 본 뒤 이어 갑니다")
    : t("browser.workspace.paused", "작업 일시정지");
  if (tab.workspace.mode === "human") return t("browser.workspace.human", "내가 조작 중 · 에이전트 입력 차단");
  return tab.workspace.needsObservation
    ? t("browser.workspace.observation", "에이전트 제어 · 새 화면 확인 후 입력 가능")
    : t("browser.workspace.agent", "에이전트 제어");
}

function buildBrowserWorkspaceBar() {
  const bar = document.createElement("section");
  bar.className = "browser-workspace-bar";
  bar.hidden = true;
  // 막대의 이름은 읽는 기계에게만 말한다 — 눈에는 탭의 「작업」 배지가 이미 말했다(2026-11-25).
  bar.dataset.i18nAria = "browser.workspace.title";
  bar.setAttribute("aria-label", t("browser.workspace.title", "전용 작업 브라우저"));
  const status = document.createElement("span");
  status.className = "browser-workspace-status";
  status.setAttribute("role", "status");
  status.setAttribute("aria-live", "polite");
  // What the bar says while the person's stop stands (t-62872).
  const stopNote = document.createElement("span");
  stopNote.className = "browser-workspace-stop-note";
  stopNote.setAttribute("role", "status");
  stopNote.hidden = true;
  // The session's regrant (t-66200): what the person's one 「다시 맡기기」
  // turned on, said in words, with its off switch beside it.
  const regrant = document.createElement("div");
  regrant.className = "browser-workspace-regrant";
  regrant.setAttribute("role", "status");
  regrant.hidden = true;
  const regrantChip = document.createElement("span");
  regrantChip.className = "browser-workspace-regrant-chip";
  const regrantOff = document.createElement("button");
  regrantOff.type = "button";
  regrantOff.className = "btn browser-workspace-regrant-off";
  regrant.append(regrantChip, regrantOff);
  const actions = document.createElement("div");
  actions.className = "browser-workspace-actions";
  for (const name of BROWSER_WORKSPACE_ACTIONS) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = `btn browser-workspace-${name}`;
    button.dataset.i18n = `browser.workspace.${name}Action`;
    button.textContent = BROWSER_WORKSPACE_ACTION_WORDS[name]();
    actions.appendChild(button);
  }
  const owner = document.createElement("div");
  owner.className = "browser-workspace-owner";
  const ownerName = document.createElement("span");
  ownerName.className = "browser-workspace-owner-name";
  const ownerSelect = document.createElement("select");
  ownerSelect.className = "browser-workspace-owner-select";
  const ownerChange = document.createElement("button");
  ownerChange.type = "button";
  ownerChange.className = "btn browser-workspace-owner-change";
  const ownerError = document.createElement("span");
  ownerError.className = "browser-workspace-owner-error";
  ownerError.setAttribute("role", "status");
  owner.append(ownerName, ownerSelect, ownerChange, ownerError);
  const previewNote = document.createElement("span");
  previewNote.className = "browser-workspace-preview-note";
  previewNote.setAttribute("role", "status");
  const retry = document.createElement("button");
  retry.type = "button";
  retry.className = "btn browser-workspace-retry";
  actions.appendChild(retry);
  bar.append(status, stopNote, regrant, owner, previewNote, actions);
  return bar;
}

function buildBrowserWorkspaceSurface() {
  const surface = document.createElement("div");
  surface.className = "browser-workspace-surface";
  surface.hidden = true;
  const frame = document.createElement("img");
  frame.className = "browser-workspace-frame";
  frame.draggable = false;
  frame.hidden = true;
  const caption = document.createElement("p");
  caption.className = "browser-workspace-caption";
  surface.append(frame, caption);
  return surface;
}

/* Whether a work browser's state leaves its bar nothing to change now: a
 * change of it still out, its state unknown or in error, or its pause still
 * waiting for an input to end. */
function browserWorkspaceBlocked(tab) {
  return !!tab.workspacePending || !tab.workspace || !!tab.workspaceError || tab.workspace.mode === "pausing";
}

/* Whether a work browser's bar may hand it to an agent now: not while it is
 * blocked or already in an agent's hands, not without an agent to hand it
 * to, and not while the person's stop stands — the backend refuses the agent
 * until the band's resume (t-62872). */
function browserWorkspaceHandsToAgent(tab) {
  return !browserWorkspaceBlocked(tab) && tab.workspace?.mode !== "agent" && browserWorkspaceStop === null
    && browserWorkspaceAgentOwner(tab) !== null;
}

/* The person's stop on a work browser's bar (t-62872): while it stands the
 * bar offers no hand-back to an agent and says, in one line, that the agent
 * waits for the band's resume. Pausing it and taking it by hand stay the
 * person's. Painted with the bar, and alone when the stop comes or goes — two
 * writes, so the stop's pauses never wait behind a whole bar's paint. */
function paintBrowserWorkspaceStopHold(host, tab) {
  host.querySelector(".browser-workspace-agent").disabled = !browserWorkspaceHandsToAgent(tab);
  const note = host.querySelector(".browser-workspace-stop-note");
  note.hidden = browserWorkspaceStop === null;
  writeTextContent(note, t("browser.workspace.personsStop", "Computer Use 정지 중 · 에이전트는 ‘다시 시작’을 누를 때까지 기다립니다"));
}

/* The session's regrant on a work browser's bar (t-66200): shown while the
 * backend says it is on — the person's one 「다시 맡기기」 turned it on —
 * with its own off switch. Nothing keeps it: it ends with the tab, with the
 * person's ‘내가 조작’, or here. */
function paintBrowserWorkspaceRegrant(host, tab) {
  const row = host.querySelector(".browser-workspace-regrant");
  row.hidden = tab.workspace?.regrant !== true;
  const chip = row.querySelector(".browser-workspace-regrant-chip");
  writeTextContent(chip, t("browser.workspace.regrant", "자동 재위임 · 이 세션"));
  chip.dataset.tip = t("browser.workspace.regrantHint", "결과를 모르는 변경 뒤에도 에이전트가 새로 보면 이어 갑니다. 탭을 닫거나 ‘내가 조작’을 누르면 꺼집니다.");
  const off = row.querySelector(".browser-workspace-regrant-off");
  writeTextContent(off, t("browser.workspace.regrantOff", "끄기"));
  off.setAttribute("aria-label", t("browser.workspace.regrantOffName", "자동 재위임 끄기"));
  off.disabled = !!tab.workspacePending || !!tab.workspaceRegrantEnding;
}

/* The person turns the session's regrant off on the bar (t-66200): the
 * backend answers the tab's state, which the bar takes like any other. */
async function endBrowserWorkspaceRegrant(tab) {
  if (!browserWorkspaceLive(tab) || !tab.agentWorkspace || tab.workspace?.regrant !== true
    || tab.workspaceRegrantEnding) return;
  const label = tab.label;
  tab.workspaceRegrantEnding = true;
  paintBrowserWorkspaceTab(tab);
  try {
    const said = await invoke("end_browser_workspace_regrant", { label });
    if (browserWorkspaceLive(tab, label)) applyBrowserWorkspaceState(tab, said);
  } catch {
    if (browserWorkspaceLive(tab, label)) void refreshBrowserWorkspace(tab);
  } finally {
    if (browserWorkspaceLive(tab, label)) {
      tab.workspaceRegrantEnding = false;
      paintBrowserWorkspaceTab(tab);
    }
  }
}

function paintBrowserWorkspace(host, tab) {
  const managed = tab.agentWorkspace === true;
  const control = browserWorkspaceCanControl(tab);
  host.classList.toggle("is-browser-workspace", managed);
  host.classList.toggle("is-browser-workspace-human", managed && control);
  host.querySelector(".browser-workspace-bar").hidden = !managed;
  host.querySelector(".browser-address").readOnly = !control;
  host.querySelector(".browser-address").setAttribute("aria-label", managed
    ? t("browser.workspace.address", "작업 페이지 주소") : t("browser.address", "주소를 입력하거나 검색"));
  for (const name of ["back", "forward", "reload", "find", "menu", "markup"]) {
    host.querySelector(`.browser-${name}`).disabled = !control || (name === "markup" && managed && tab.workspace?.snapshotSupported !== true);
  }
  for (const name of ["grab", "annotate"]) {
    host.querySelector(`.browser-${name}`).disabled = !control || !tab.url || tab.url === BROWSER_BLANK_URL;
  }
  const surface = host.querySelector(".browser-workspace-surface");
  surface.hidden = !managed || control;
  if (browserWorkspaceCaptureTarget !== tab || browserWorkspaceCaptureHost !== host) {
    surface.querySelector("img").removeAttribute("src");
    surface.querySelector("img").hidden = true;
  }
  if (!managed) {
    surface.querySelector("img").removeAttribute("src");
    return;
  }
  writeTextContent(host.querySelector(".browser-workspace-status"), browserWorkspaceWords(tab));
  host.querySelector(".browser-workspace-bar").setAttribute("aria-busy", String(!!tab.workspacePending));
  host.querySelector(".browser-workspace-watch").hidden = tab.workspaceViewing === true;
  host.querySelector(".browser-workspace-collapse").hidden = tab.workspaceViewing !== true;
  const blocked = browserWorkspaceBlocked(tab);
  for (const name of BROWSER_WORKSPACE_ACTIONS) {
    writeTextContent(host.querySelector(`.browser-workspace-${name}`), BROWSER_WORKSPACE_ACTION_WORDS[name]());
  }
  for (const [name, mode] of [["pause", "paused"], ["human", "human"], ["agent", "agent"]]) {
    const button = host.querySelector(`.browser-workspace-${name}`);
    // The hand-back to an agent is the stop's painter's, below.
    if (mode !== "agent") button.disabled = blocked || tab.workspace?.mode === mode;
    button.setAttribute("aria-pressed", String(tab.workspace?.mode === mode));
  }
  paintBrowserWorkspaceStopHold(host, tab);
  paintBrowserWorkspaceRegrant(host, tab);
  const refresh = host.querySelector(".browser-workspace-refresh");
  refresh.hidden = !!tab.workspace && !tab.workspaceError && tab.workspace.mode !== "pausing";
  refresh.disabled = !!tab.workspacePending || !!tab.workspaceReading;
  paintBrowserWorkspaceOwner(host, tab);
  const unsupported = tab.workspace?.snapshotSupported === false;
  const previewNote = host.querySelector(".browser-workspace-preview-note");
  previewNote.hidden = control || (!unsupported && !tab.workspaceCaptureError);
  writeTextContent(previewNote, unsupported
    ? t("browser.workspace.unsupported", "이 환경에서는 관전 화면을 지원하지 않습니다. ‘내가 조작’으로 직접 사용할 수 있습니다.")
    : t("browser.workspace.captureError", "화면을 가져오지 못했습니다. ‘화면 다시 보기’를 누르거나 ‘내가 조작’으로 직접 사용할 수 있습니다."));
  const retry = host.querySelector(".browser-workspace-retry");
  retry.hidden = control || unsupported || !tab.workspaceCaptureError;
  retry.disabled = !!tab.workspacePending || !tab.workspace || !!tab.workspaceError;
  writeTextContent(retry, t("browser.workspace.retry", "화면 다시 보기"));
  surface.querySelector("img").alt = t("browser.workspace.frame", "작업 브라우저의 현재 화면");
  // 접은 화면만 제 사정을 말한다. 지켜보는 화면 밑의 「보기만 가능합니다…」는 막대의 단추와 방패의 꼬리표가
  // 이미 하는 말이었다(2026-11-25).
  const caption = surface.querySelector(".browser-workspace-caption");
  caption.hidden = tab.workspaceViewing === true;
  writeTextContent(caption, t("browser.workspace.folded", "화면을 접어도 작업 브라우저는 유지됩니다. ‘지금 보기’로 화면을 확인하세요."));
  host.querySelector(".browser-failure").hidden = !control || !tab.navFailure;
}

function clearBrowserWorkspaceFrames() {
  for (const frame of document.querySelectorAll(".browser-workspace-frame[src]")) {
    frame.removeAttribute("src");
    frame.hidden = true;
  }
}

/* The work browser the snapshots watch: one the person watches on screen that
 * is not watched live (t-66513). A capture that misses keeps the tab here — its
 * last frame stays and the loop tries again — so a watch never goes dark
 * because one capture met another. */
function browserWorkspaceWatcher() {
  const visible = tabs.filter((tab) => tab.kind === "browser" && tab.agentWorkspace && tab.workspaceViewing
    && tab.workspace && tab.workspace.mode !== "human" && tab.workspace.snapshotSupported === true
    && !tab.workspaceError && !tab.workspacePending && !browserWorkspaceWatchesLive(tab)
    && browserWorkspaceOnScreen(tab));
  return visible.find((tab) => tab.id === activeTabId) ?? visible[0] ?? null;
}

/* The gap from one capture's start to the next (t-66513): a second while they
 * land, then one, two, four and at most five seconds after misses in a row. */
function browserWorkspaceCaptureGap() {
  if (browserWorkspaceCaptureMisses === 0) return BROWSER_WORKSPACE_CAPTURE_MS;
  return Math.min(BROWSER_WORKSPACE_RETRY_MAX_MS, BROWSER_WORKSPACE_CAPTURE_MS * 2 ** (browserWorkspaceCaptureMisses - 1));
}

/* The watch moved to another tab, or stopped: its misses are forgotten, and a
 * note the old tab raised goes with them. */
function forgetBrowserWorkspaceMisses(tab) {
  browserWorkspaceCaptureMisses = 0;
  browserWorkspaceCaptureMissedAt = null;
  clearTimeout(browserWorkspaceCaptureNoticeTimer);
  browserWorkspaceCaptureNoticeTimer = 0;
  if (tab?.workspaceCaptureError) {
    tab.workspaceCaptureError = false;
    const host = groups.get(tab.pane)?.browserView;
    if (host?._browserTab === tab) paintBrowserWorkspace(host, tab);
  }
}

/* A capture missed: the frame stays, the gap grows, and the note comes once the
 * misses have run five seconds with no frame between (t-66513). */
function browserWorkspaceCaptureMissed(tab) {
  browserWorkspaceCaptureMisses += 1;
  if (browserWorkspaceCaptureMissedAt !== null) return;
  browserWorkspaceCaptureMissedAt = performance.now();
  clearTimeout(browserWorkspaceCaptureNoticeTimer);
  browserWorkspaceCaptureNoticeTimer = setTimeout(() => {
    browserWorkspaceCaptureNoticeTimer = 0;
    if (browserWorkspaceCaptureMissedAt === null || browserWorkspaceCaptureTarget !== tab || !browserWorkspaceLive(tab)) return;
    tab.workspaceCaptureError = true;
    const host = groups.get(tab.pane)?.browserView;
    if (host?._browserTab === tab) paintBrowserWorkspace(host, tab);
  }, BROWSER_WORKSPACE_NOTICE_MS);
}

function syncBrowserWorkspaceCapture() {
  const wanted = browserWorkspaceWatcher();
  const host = wanted ? groups.get(wanted.pane)?.browserView : null;
  const revision = wanted?.workspace.revision ?? null;
  if (browserWorkspaceCaptureTarget !== wanted || browserWorkspaceCaptureHost !== host || browserWorkspaceCaptureRevision !== revision) {
    clearTimeout(browserWorkspaceCaptureTimer);
    browserWorkspaceCaptureTimer = 0;
    browserWorkspaceCaptureEpoch += 1;
    // Another tab or another view drops the frame; the same view of the same
    // tab at a newer revision keeps it until the next one lands (t-66513).
    if (browserWorkspaceCaptureTarget !== wanted || browserWorkspaceCaptureHost !== host) {
      forgetBrowserWorkspaceMisses(browserWorkspaceCaptureTarget);
      clearBrowserWorkspaceFrames();
    }
    browserWorkspaceCaptureTarget = wanted;
    browserWorkspaceCaptureHost = host;
    browserWorkspaceCaptureRevision = revision;
  }
  if (!wanted || browserWorkspaceCaptureTimer || browserWorkspaceCaptureBusy) return;
  const epoch = browserWorkspaceCaptureEpoch;
  const delay = Math.max(0, browserWorkspaceCaptureAt + browserWorkspaceCaptureGap() - performance.now());
  browserWorkspaceCaptureTimer = setTimeout(() => {
    browserWorkspaceCaptureTimer = 0;
    void captureBrowserWorkspace(wanted, epoch);
  }, delay);
}

async function captureBrowserWorkspace(tab, epoch) {
  if (browserWorkspaceCaptureBusy || epoch !== browserWorkspaceCaptureEpoch || browserWorkspaceWatcher() !== tab) return;
  browserWorkspaceCaptureBusy = true;
  const label = tab.label;
  try {
    await browserPlacing;
    if (epoch !== browserWorkspaceCaptureEpoch || browserWorkspaceWatcher() !== tab) return;
    browserWorkspaceCaptureAt = performance.now();
    const frame = await invoke("browser_snapshot", { label });
    if (epoch !== browserWorkspaceCaptureEpoch || !browserWorkspaceLive(tab, label) || browserWorkspaceWatcher() !== tab) return;
    if (typeof frame !== "string" || frame.length > BROWSER_WORKSPACE_FRAME_MAX_BYTES
      || !/^data:image\/(png|jpeg|webp);base64,[A-Za-z0-9+/=\r\n]+$/.test(frame)) throw new Error("invalid_frame");
    const host = groups.get(tab.pane)?.browserView;
    const image = host?.querySelector(".browser-workspace-frame");
    if (host?._browserTab !== tab || !image) return;
    clearBrowserWorkspaceFrames();
    image.src = frame;
    image.hidden = false;
    forgetBrowserWorkspaceMisses(tab);
  } catch {
    if (epoch === browserWorkspaceCaptureEpoch && browserWorkspaceLive(tab, label) && browserWorkspaceWatcher() === tab) {
      browserWorkspaceCaptureMissed(tab);
    }
  } finally {
    browserWorkspaceCaptureBusy = false;
    syncBrowserWorkspaceCapture();
  }
}

/* 「화면 다시 보기」: the watch tries now (t-66513) — live again where the
 * shield stands, else a snapshot at once — instead of at its next gap. */
function retryBrowserWorkspaceView(tab) {
  if (!browserWorkspaceLive(tab) || tab.workspacePending || tab.workspace?.snapshotSupported !== true) return;
  tab.workspaceLiveError = false;
  tab.workspaceViewing = true;
  tab.workspaceViewEpoch = (tab.workspaceViewEpoch ?? 0) + 1;
  if (browserWorkspaceCaptureTarget === tab) {
    clearTimeout(browserWorkspaceCaptureTimer);
    browserWorkspaceCaptureTimer = 0;
    browserWorkspaceCaptureMisses = 0;
    browserWorkspaceCaptureAt = -Infinity;
  }
  paintBrowserWorkspaceTab(tab);
}

/* What else reads the work browsers' state when their chrome repaints: the
 * band and the work screen panel (t-62464, t-62872) lay their painter here
 * when their file loads, so this file never names a function a later file
 * defines (t-63505). */
const browserWorkspaceChromeReaders = new Set();

function paintBrowserWorkspaceChrome() {
  const managed = tabs.filter((tab) => tab.kind === "browser" && tab.agentWorkspace && tab.worktree === activeWorktreePath);
  const run = el("run-command");
  let launcher = el("browser-workspace-launcher");
  if (!launcher && run) {
    launcher = document.createElement("button");
    launcher.id = "browser-workspace-launcher";
    launcher.type = "button";
    launcher.className = "chrome-run browser-workspace-launcher";
    launcher.addEventListener("click", () => {
      const owned = tabs.filter((tab) => tab.kind === "browser" && tab.agentWorkspace && tab.worktree === activeWorktreePath);
      const shown = owned.find((tab) => tab.workspaceViewing && browserWorkspaceOnScreen(tab));
      if (shown) collapseBrowserWorkspace(shown);
      else if (owned.length) watchBrowserWorkspace(owned.at(-1), { beside: true });
    });
    run.before(launcher);
  }
  if (launcher) {
    launcher.hidden = managed.length === 0 || stagePagesCover();
    const shown = managed.some((tab) => tab.workspaceViewing && browserWorkspaceOnScreen(tab));
    writeTextContent(launcher, shown ? t("browser.workspace.collapseAction", "원래 창으로 접기")
      : t("browser.workspace.launcher", "옆에 작업 보기 · {{n}}개", { n: managed.length }));
    launcher.setAttribute("aria-expanded", String(shown));
  }
  for (const tab of managed) {
    for (const node of document.querySelectorAll(".tab[data-tab]")) {
      if (node.dataset.tab !== tab.id) continue;
      let badge = node.querySelector(".browser-workspace-tab-badge");
      if (!badge) {
        badge = document.createElement("span");
        badge.className = "browser-workspace-tab-badge";
        node.querySelector(".tab-label")?.before(badge);
      }
      writeTextContent(badge, t("browser.workspace.badge", "작업"));
    }
  }
  // Every change of theirs is painted here: the person's stop walks what it
  // still owes them (t-62872), and the band and the work screen panel say
  // who holds each and how far the stop reached (t-62464).
  holdBrowserWorkspacesStopped();
  for (const read of browserWorkspaceChromeReaders) read();
}

/* 좁은 판의 주소창(실측 browser-address-bar-expansion.ts): 다른 툴바
 * 컨트롤은 전부 flex:none이라 판이 좁아지면 짜부라드는 것은 주소창의
 * 슬롯뿐이다. 슬롯이 220px(:5) 밑이면 접힌 것이고(:7-9), 접힌 채 focus
 * 중이면 입력이 툴바 위 오버레이로 서서 URL 편집을 지킨다(:11-19,
 * issue #11090). */
const BROWSER_ADDRESS_MIN_INLINE_PX = 220; // browser-address-bar-expansion.ts:5

function browserAddressCollapsed(inlineWidth) {
  return inlineWidth !== null && inlineWidth < BROWSER_ADDRESS_MIN_INLINE_PX;
}

/* 폭과 focus가 함께 정한다 — 둘 다일 때만 오버레이. 재는 것이 입력이
 * 아니라 슬롯인 이유는 원본 주석 그대로다: 입력이 떠 있는 동안에도 슬롯은
 * flex 폭을 지키므로 측정이 오버레이와 진동하지 않는다
 * (BrowserAddressBar.tsx:45-46). */
function syncAddressOverlay(host) {
  if (!host) return;
  const slot = host.querySelector(".browser-address-slot");
  const address = host.querySelector(".browser-address");
  if (!slot || !address) return;
  const focused = document.activeElement === address;
  // 두 줄로 선 도구줄에서는 주소가 제 줄을 다 쓴다 — 띄워서 얻을 폭이 없다.
  address.classList.toggle(
    "is-overlaying",
    focused && !host.classList.contains("is-toolbar-stacked")
      && browserAddressCollapsed(slot.getBoundingClientRect().width),
  );
}

/* 좁은 판의 도구줄: 단추들과 주소 슬롯의 바닥 폭이 한 줄에 서지 못하는 판에서는 두 줄로 선다 — 위에 이동
 * 단추와 주소, 아래에 도구(`is-toolbar-stacked`). 넘친 단추는 판 밖으로 잘려 누를 수 없었다: 창의 기본
 * 크기에서 옆에 나눈 판(320px)의 ⚙ 메뉴와 「기본 브라우저로 열기」가 그랬다(2026-11-25 실측, 한 줄에 360px).
 * 한 줄에 드는 폭은 재서 안다 — 보이는 자식의 폭(주소 슬롯은 제 min-width), 틈, 안쪽 여백. 두 줄이 된 뒤에도
 * 이 값들은 그대로라 재는 것이 접힘과 진동하지 않는다. */
function browserToolbarOneRowWidth(toolbar) {
  const style = getComputedStyle(toolbar);
  let width = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
  let shown = 0;
  for (const child of toolbar.children) {
    const childStyle = getComputedStyle(child);
    // 숨은 것과, 줄 위에 떠서 자리를 차지하지 않는 것은 세지 않는다.
    if (childStyle.display === "none" || childStyle.position === "absolute") continue;
    width += child.classList.contains("browser-address-slot")
      ? parseFloat(childStyle.minWidth) || 0
      : child.getBoundingClientRect().width;
    shown += 1;
  }
  return width + Math.max(0, shown - 1) * (parseFloat(style.columnGap) || 0);
}

function syncBrowserToolbarRows(host) {
  const toolbar = host?.querySelector(".browser-toolbar");
  if (!toolbar) return;
  const width = host.getBoundingClientRect().width;
  // 누운 판(폭 0)은 재지 않는다 — 다시 설 때 관찰자가 부른다.
  if (width === 0) return;
  const stacked = width < browserToolbarOneRowWidth(toolbar);
  if (host.classList.contains("is-toolbar-stacked") === stacked) return;
  host.classList.toggle("is-toolbar-stacked", stacked);
  syncAddressOverlay(host);
}

/* focus를 쥔 채 판이 좁아지는 손 — 창 크기 조절, 판 나누기 — 을 위한
 * 관찰. focus/blur의 손은 리스너가 직접 되묻는다. */
const browserAddressSlotWatch = new ResizeObserver((entries) => {
  for (const one of entries) syncAddressOverlay(one.target.closest(".browser-view"));
});

/* 문서 보기의 머리 한 줄(t-59665 ⑥): 도구 줄과 머리띠가 한 줄에 서려면 판이 도구 줄의 폭에
 * 머리띠의 최소 폭(`--artifact-reading-strip-min`)을 더한 만큼은 되어야 한다. 좁으면 둘은 전처럼
 * 위아래로 선다 — 주소줄만 접힌 채. 판의 폭으로 판다: CSS에는 판의 폭을 묻는 컨테이너가 없다. */
function syncArtifactReadingRow(host) {
  if (!host || !host.classList.contains("is-artifact-reading")) {
    host?.classList.remove("is-artifact-reading-stacked");
    return;
  }
  const toolbar = host.querySelector(".browser-toolbar");
  const width = host.getBoundingClientRect().width;
  if (!toolbar || width === 0) return;
  const stripMin = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--artifact-reading-strip-min"));
  const stacked = width < toolbar.scrollWidth + (Number.isFinite(stripMin) ? stripMin : 400);
  host.classList.toggle("is-artifact-reading-stacked", stacked);
}

const browserReadingRowWatch = new ResizeObserver((entries) => {
  for (const one of entries) {
    syncBrowserToolbarRows(one.target);
    syncArtifactReadingRow(one.target);
  }
});

/* The browser surface, BUILT rather than found: the markup file is not this
 * window's to edit, and the view is a toolbar and a hole the native page
 * shows through. Same section shape as the markup's own doc views. */
function buildBrowserView() {
  const host = document.createElement("section");
  host.className = "file-view browser-view";
  host.hidden = true;
  const bar = document.createElement("div");
  bar.className = "browser-toolbar";
  // The words arrive as a data row — `{ key, name }`, the same shape the
  // theme picker carries its names in. The KEY has to ride on the element,
  // not just the sentence it produced: this view is built during load, before
  // a stored language has been applied, so what is baked in here is the
  // Korean fallback and `applyLocale` is what later puts the chosen language
  // on it. It can only find an element that says which key it wears.
  const button = (name, glyph, words) => {
    const it = document.createElement("button");
    it.className = "browser-btn " + name;
    it.innerHTML = icon(glyph);
    // `data-tip`, not `title`: the tooltip this window draws is its own.
    it.dataset.i18nTitle = words.key;
    it.dataset.i18nAria = words.key;
    const said = t(words.key, words.name);
    it.dataset.tip = said;
    it.setAttribute("aria-label", said);
    return it;
  };
  bar.append(
    button("browser-back", "back", { key: "browser.back", name: "뒤로" }),
    button("browser-forward", "forward", { key: "browser.forward", name: "앞으로" }),
    button("browser-reload", "refresh", { key: "browser.reload", name: "새로고침" }),
  );
  const address = document.createElement("input");
  address.className = "browser-address";
  address.type = "text";
  address.spellcheck = false;
  address.dataset.i18nPlaceholder = "browser.address";
  address.placeholder = t("browser.address", "주소를 입력하거나 검색");
  // 슬롯이 입력의 flex 자리를 대신 쥔다 — 입력이 오버레이로 떠도 이웃
  // 단추가 밀리지 않고, 접힌 뒤에도 최소 폭이 남아 다시 여는 어포던스가
  // 된다(원본 min-w-11 슬롯, BrowserAddressBar.tsx:330-333).
  const addressSlot = document.createElement("div");
  addressSlot.className = "browser-address-slot";
  addressSlot.appendChild(address);
  // The zoom answer, said briefly where the eye already is. Orca floats a
  // pill over the page's top-right corner; our page is a NATIVE pane that
  // owns that rectangle, so the same words stand at the toolbar's edge
  // instead (recorded deviation) — same 1400ms stay (:11079).
  const zoomNote = document.createElement("span");
  zoomNote.className = "browser-zoom-note";
  zoomNote.hidden = true;
  zoomNote.setAttribute("role", "status");
  zoomNote.setAttribute("aria-live", "polite");
  bar.append(
    addressSlot,
    zoomNote,
    button("browser-grab", "wand", { key: "browser.grab", name: "요소 잡아 에이전트로 보내기" }),
    button("browser-annotate", "pencil", { key: "browser.annotate", name: "요소에 주석 달기" }),
    button("browser-markup", "pen-tool", { key: "browser.markup", name: "스크린샷에 그리기" }),
    button("browser-find", "search", { key: "browser.find", name: "페이지에서 찾기" }),
    button("browser-menu", "gear", { key: "browser.menu", name: "브라우저 메뉴" }),
  );
  // ⚙ 는 메뉴를 여는 단추다: 그렇게 말해야 메뉴가 선 동안 「펼침」이 읽히고(`markMenuOpener`), Esc가 키보드를
  // 이 단추로 돌려준다 — 말하지 않으면 초점이 워크트리 목록으로 간다.
  const menu = bar.querySelector(".browser-menu");
  menu.setAttribute("aria-haspopup", "menu");
  menu.setAttribute("aria-expanded", "false");
  // 주석 수 뱃지 — Orca가 annotate 컨트롤 모서리에 다는 그 수. 뱃지 자체가
  // 보내기 문이다: 단추는 모드 토글이므로, 모인 것을 보내는 손은 따로 산다.
  const annotate = bar.querySelector(".browser-annotate");
  const badge = document.createElement("span");
  badge.className = "browser-badge";
  badge.hidden = true;
  annotate.appendChild(badge);
  // 모인 주석의 소비 문 — Orca의 annotation 배너. 뱃지는 세고, 이 줄이
  // 보내고 비운다: 14px 뱃지 하나에 숨은 문은 아무도 못 찾는다(라이브 보고
  // 2026-08-14: "쌓이고 소비가 없음"). 네이티브 판은 .browser-body의 사각형을
  // 따라가므로, 이 줄이 서면 판이 스스로 내려앉는다.
  const notes = document.createElement("div");
  notes.className = "browser-notes";
  notes.hidden = true;
  const count = document.createElement("span");
  count.className = "browser-notes-count";
  const sendNotes = document.createElement("button");
  sendNotes.type = "button";
  sendNotes.className = "browser-notes-send";
  sendNotes.textContent = t("browser.annotate.send", "에이전트로 보내기");
  const clearNotes = document.createElement("button");
  clearNotes.type = "button";
  clearNotes.className = "browser-notes-clear";
  clearNotes.textContent = t("browser.annotate.clear", "비우기");
  notes.append(count, sendNotes, clearNotes);
  // 무장 중일 때만 서는 배너 — Orca의 grab 안내줄(실행 화면 #46). 판이
  // .browser-body 사각형을 따라가므로 이 줄도 서면 판이 내려앉는다.
  const grabbar = document.createElement("div");
  grabbar.className = "browser-grabbar";
  grabbar.hidden = true;
  const grabWords = document.createElement("span");
  grabWords.className = "browser-grabbar-words";
  const grabCancel = document.createElement("button");
  grabCancel.type = "button";
  grabCancel.className = "browser-grabbar-cancel";
  grabCancel.textContent = t("browser.grab.cancel", "취소");
  grabbar.append(grabWords, grabCancel);
  // 페이지 내 찾기(1-g32): 네이티브 판은 창 DOM 위에 뜨므로 그 위에 뜬
  // 입력은 판에 삼켜진다 — grab 배너처럼 판을 밀어내는 형제 스트립으로 서고,
  // 입력은 창 DOM이라 칠 수 있다. 명령은 판에 window.find를 주입한다.
  const findbar = document.createElement("div");
  findbar.className = "browser-findbar";
  findbar.hidden = true;
  const findInput = document.createElement("input");
  findInput.className = "browser-find-input";
  findInput.type = "text";
  findInput.spellcheck = false;
  findInput.placeholder = t("browser.find.placeholder", "페이지에서 찾기");
  const findCount = document.createElement("span");
  findCount.className = "browser-find-count";
  const findPrev = document.createElement("button");
  findPrev.type = "button";
  findPrev.className = "browser-find-prev";
  findPrev.innerHTML = icon("back");
  findPrev.dataset.tip = t("browser.find.prev", "이전");
  findPrev.setAttribute("aria-label", t("browser.find.prev", "이전"));
  const findNext = document.createElement("button");
  findNext.type = "button";
  findNext.className = "browser-find-next";
  findNext.innerHTML = icon("forward");
  findNext.dataset.tip = t("browser.find.next", "다음");
  findNext.setAttribute("aria-label", t("browser.find.next", "다음"));
  const findClose = document.createElement("button");
  findClose.type = "button";
  findClose.className = "browser-find-close";
  findClose.textContent = t("browser.find.close", "닫기");
  // Orca의 구분 막대: 개수와 화살표, 화살표와 닫기 사이에 한 줄씩 선다.
  const findSepA = document.createElement("span");
  findSepA.className = "browser-find-sep";
  const findSepB = document.createElement("span");
  findSepB.className = "browser-find-sep";
  findbar.append(findInput, findCount, findSepA, findPrev, findNext, findSepB, findClose);
  // 주소 히스토리 제안(B02 ①): Orca는 주소창 아래 팝오버로 띄우지만 우리
  // 페이지는 네이티브 판이라 DOM이 그 위에 설 수 없다 — 찾기 스트립처럼
  // 판을 밀어내는 형제로 선다(기록된 이탈, 1-g83).
  const suggest = document.createElement("div");
  suggest.className = "browser-suggest";
  suggest.hidden = true;
  // 북마크 줄(t-79331 ④): 크롬의 즐겨찾기 바처럼 도구줄 밑에 서고, 같은
  // 네이티브-판 이유로 판을 밀어내는 형제다. 가져온 북마크가 있는 프로필의
  // 판에서만 선다.
  const bookmarks = document.createElement("div");
  bookmarks.className = "browser-bookmarks";
  bookmarks.hidden = true;
  bookmarks.setAttribute("role", "toolbar");
  bookmarks.dataset.i18nAria = "browser.bookmarks";
  bookmarks.setAttribute("aria-label", t("browser.bookmarks", "북마크"));
  // 다운로드 행(B02 ③): Orca의 알림 행처럼 툴바 밑에 서고, 같은 네이티브-판
  // 이유로 판을 밀어내는 형제다. 진행률은 없다 — tauri의 다운로드 훅은
  // 바이트 흐름을 주지 않는다(기록된 이탈).
  const dlbar = document.createElement("div");
  dlbar.className = "browser-dlbar";
  dlbar.hidden = true;
  const body = document.createElement("div");
  body.className = "browser-body";
  const failure = document.createElement("section");
  failure.className = "browser-failure";
  failure.hidden = true;
  failure.setAttribute("role", "status");
  const failureTitle = document.createElement("h2");
  failureTitle.className = "browser-failure-title";
  const failureUrl = document.createElement("p");
  failureUrl.className = "browser-failure-url";
  const failureCopy = document.createElement("p");
  failureCopy.className = "browser-failure-copy";
  const failureActions = document.createElement("div");
  failureActions.className = "browser-failure-actions";
  for (const name of ["retry", "auto"]) {
    const action = document.createElement("button");
    action.type = "button";
    action.className = `btn browser-failure-${name}`;
    failureActions.appendChild(action);
  }
  failure.append(failureTitle, failureUrl, failureCopy, failureActions);
  body.append(failure, buildBrowserWorkspaceSurface());
  // 아티팩트 페이지의 머리띠(t-3233 §5): 갤러리에서 연 페이지에만 서고, 판이
  // .browser-body 사각형을 따라가므로 이 줄도 서면 판이 내려앉는다.
  const closeNote = document.createElement("div");
  closeNote.className = "browser-agent-close-note";
  closeNote.hidden = true;
  closeNote.setAttribute("role", "status");
  // 폼 채움 띠(t-79331 ③): 다운로드 줄처럼 판을 밀어내는 형제다 — 판은 창 DOM
  // 위에 뜨므로 그 위에 선 것은 판에 삼켜진다. 채움은 사람의 손만 한다:
  // 에이전트의 누름은 이 띠에서 막힌다.
  const fillbar = document.createElement("div");
  fillbar.className = "browser-fillbar";
  fillbar.hidden = true;
  fillbar.setAttribute("role", "status");
  fillbar.dataset.personOnly = "";
  host.append(bar, buildBrowserWorkspaceBar(), closeNote, artifactStripNode(), artifactHintNode(), suggest, bookmarks, dlbar, fillbar, notes, grabbar, findbar, body);
  return host;
}

/* 개발자 도구 — Orca의 "Open browser devtools". ⚙ 메뉴의 줄이 부른다: 도구줄의 단추였으나, 좁은 판에서
 * 주소가 설 자리를 단추 열 개가 먼저 가져갔다(2026-11-25). */
function openBrowserDevtools(tab) {
  if (!browserWorkspaceCanControl(tab)) return;
  invoke("browser_devtools", browserWorkspaceArgs(tab)).catch(() => {});
  // macOS의 인스펙터는 이 창 안에 도킹하며 창을 다시 나눈다 — 문서가
  // 줄어드는 동안 판이 옛 자리에 떠 있으면 인스펙터를 덮는 흰 면이 된다
  // (라이브 보고 2026-08-14 #63). 반영이 끝날 때까지 몇 번 다시 잰다;
  // 닫힘도 같은 줄이므로 같은 버스트가 되돌린다.
  for (const wait of [200, 600, 1200]) {
    setTimeout(syncBrowserPanes, wait);
  }
}

/* ⚙ 메뉴의 뷰포트 줄이 하는 말: 기본 자리면 이름만, 상자를 입었으면 그 상자까지. 줄 끝의 ›는 북마크 폴더
 * 줄과 같은 표시다 — 누르면 그 자리에 고르는 메뉴가 선다. */
function browserViewportWords(tab) {
  const name = t("browser.viewport", "뷰포트 크기");
  const worn = BROWSER_VIEWPORT_PRESETS.find((one) => one.id === tab.viewport)?.label
    ?? (customViewportOf(tab.viewport) ? tab.viewport : null);
  return worn === null ? `${name} ›` : `${name} · ${worn} ›`;
}

/* 뷰포트 크기를 고르는 메뉴(1-g19): 기본 자리와 Orca의 일곱 프리셋. ⚙ 메뉴의 한 줄이 연다 — 아홉 줄이 ⚙ 메뉴에
 * 늘 펼쳐져 있어 그 메뉴가 열여섯 줄이었다(2026-11-25). 에이전트가 건 맞춤 상자(`WxH`)는 줄이 없으므로 어느
 * 줄에도 표시가 서지 않는다. */
function openBrowserViewportMenu(tab, box, opener = null) {
  const wear = (viewport) => {
    if (!browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab)) return;
    tab.viewport = viewport;
    syncBrowserPanes();
    rememberBrowserOpenTabs();
  };
  openSidebarMenu(box.left, box.bottom + 4, [
    { caption: t("browser.viewport", "뷰포트 크기") },
    {
      label: t("browser.viewportDefault", "기본"),
      choice: true,
      checked: !tab.viewport,
      run: () => wear(null),
    },
    ...BROWSER_VIEWPORT_PRESETS.map((preset) => ({
      label: preset.label,
      choice: true,
      checked: tab.viewport === preset.id,
      run: () => wear(preset.id),
    })),
  ], opener);
}

/* Give a host its hands, once per NODE — the clone a second leaf gets arrives
 * with dead buttons, and this is what brings them to life. The handlers read
 * `host._browserTab`, which every paint refreshes: a listener holding the tab
 * it was born beside would steer a tab that moved leaves long ago. */
function wireBrowserHost(host) {
  if (browserWired.has(host)) return;
  browserWired.add(host);
  // The first pane to be wired starts the right-click watch; it costs
  // nothing while no pane is in front (1-g13).
  watchBrowserMenu();
  browserBodyWatch.observe(host.querySelector(".browser-body"));
  browserReadingRowWatch.observe(host);
  const held = () => host._browserTab;
  host.querySelector(".browser-workspace-owner-select").addEventListener("change", (event) => {
    const tab = held();
    if (!browserWorkspaceLive(tab) || tab.workspacePending) return;
    const value = event.currentTarget.value;
    tab.workspaceOwnerChoice = value;
    tab.workspaceOwnerError = value !== "" && !browserWorkspaceOwnerCandidates(tab).some((one) => one.value === value);
    paintBrowserWorkspaceTab(tab);
  });
  host.querySelector(".browser-workspace-owner-change").addEventListener("click", () => {
    const tab = held();
    if (!browserWorkspaceLive(tab) || tab.workspacePending || !["paused", "human"].includes(tab.workspace?.mode)) return;
    tab.workspaceOwnerEditing = true;
    paintBrowserWorkspaceTab(tab);
  });
  host.querySelector(".browser-workspace-retry").addEventListener("click", () => {
    retryBrowserWorkspaceView(held());
  });
  for (const name of BROWSER_WORKSPACE_ACTIONS) {
    host.querySelector(`.browser-workspace-${name}`).addEventListener("click", () => {
      const tab = held();
      if (!browserWorkspaceLive(tab) || !tab.agentWorkspace) return;
      if (name === "watch") watchBrowserWorkspace(tab);
      else if (name === "collapse") collapseBrowserWorkspace(tab);
      else if (name === "refresh") void refreshBrowserWorkspace(tab);
      // The bar's 「다시 맡기기」 is the press that turns the session's
      // regrant on (t-66200).
      else void setBrowserWorkspaceMode(tab, name === "pause" ? "paused" : name, { regrant: name === "agent" });
    });
  }
  host.querySelector(".browser-workspace-regrant-off").addEventListener("click", () => {
    void endBrowserWorkspaceRegrant(held());
  });
  const surface = host.querySelector(".browser-workspace-surface");
  for (const type of ["pointerdown", "pointerup", "click", "dblclick", "contextmenu", "wheel", "keydown", "keyup", "dragstart", "touchstart"]) {
    surface.addEventListener(type, (event) => {
      event.preventDefault();
      event.stopPropagation();
    }, { passive: false });
  }
  host.querySelector(".browser-failure-retry").addEventListener("click", () => {
    const tab = held();
    if (tab?.navFailure && browserWorkspaceCanControl(tab)) void retryBrowserFailure(tab, { manual: true });
  });
  host.querySelector(".browser-failure-auto").addEventListener("click", () => {
    const tab = held();
    if (!tab?.navFailure || !browserWorkspaceCanControl(tab)) return;
    tab.navFailure.paused = !tab.navFailure.paused;
    cancelBrowserRetry(tab);
    paintBrowserView(tab);
  });
  host.querySelector(".browser-back").addEventListener("click", () => {
    const tab = held();
    if (browserWorkspaceCanControl(tab)) invoke("browser_history", browserWorkspaceArgs(tab, { delta: -1 })).catch(() => {});
  });
  host.querySelector(".browser-forward").addEventListener("click", () => {
    const tab = held();
    if (browserWorkspaceCanControl(tab)) invoke("browser_history", browserWorkspaceArgs(tab, { delta: 1 })).catch(() => {});
  });
  // Orca's same button: loading → stop, else reload.
  host.querySelector(".browser-reload").addEventListener("click", () => {
    const tab = held();
    if (!browserWorkspaceCanControl(tab)) return;
    if (tab.navFailure) {
      if (tab.loading) {
        tab.navFailure.paused = true;
        tab.loading = false;
        cancelBrowserRetry(tab);
        void invoke("browser_stop", browserWorkspaceArgs(tab)).catch(() => {});
        paintBrowserView(tab);
      } else void retryBrowserFailure(tab, { manual: true });
      return;
    }
    tab.navigationStopped = tab.loading === true;
    invoke(tab.loading ? "browser_stop" : "browser_reload", browserWorkspaceArgs(tab)).catch(() => {});
  });
  // Design mode: arm the crosshair in the guest, poll for the pick, hand what
  // it grabbed to an agent terminal (1-g5). The button is a toggle — a second
  // click stands the crosshair down.
  host.querySelector(".browser-grab").addEventListener("click", () => {
    if (held()) toggleBrowserGrab(host, "copy");
  });
  host.querySelector(".browser-grabbar-cancel").addEventListener("click", () => {
    stopBrowserGrab(true);
  });
  host.querySelector(".browser-find").addEventListener("click", () => {
    const tab = held();
    if (tab) toggleBrowserFind(host, tab);
  });
  const findInput = host.querySelector(".browser-find-input");
  // 치는 동안에도 찾는다(1-g34) — Enter를 기다리지 않는다.
  findInput.addEventListener("input", () => {
    const tab = held();
    if (tab) scheduleBrowserFind(tab, findInput.value);
  });
  findInput.addEventListener("keydown", (event) => {
    // Orca의 handleKeyDown 첫 줄과 같다: 위젯 경계에서 키를 세운다. 여기의
    // Esc가 창까지 오르면 '읽기 표면은 Esc로 닫는다'가 탭째로 닫아버린다.
    event.stopPropagation();
    const tab = held();
    if (!tab) return;
    if (event.key === "Enter") {
      event.preventDefault();
      pressBrowserFind(tab, findInput.value, !event.shiftKey);
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeBrowserFind(host, tab);
    }
  });
  host.querySelector(".browser-find-next").addEventListener("click", () => {
    const tab = held();
    if (tab) pressBrowserFind(tab, findInput.value, true);
  });
  host.querySelector(".browser-find-prev").addEventListener("click", () => {
    const tab = held();
    if (tab) pressBrowserFind(tab, findInput.value, false);
  });
  host.querySelector(".browser-find-close").addEventListener("click", () => {
    const tab = held();
    if (tab) closeBrowserFind(host, tab);
  });
  // Orca의 ⚙ 메뉴: 프로필(1-g26 — 판은 자기 쿠키 단지에서 다시 선다),
  // 뷰포트 크기(1-g19), 쿠키 가져오기(지시서 C3 — 심기 문이 섰다:
  // `import_browser_cookies`), 설정 문. 세 묶음이다: 어느 단지인가(고르는
  // 줄), 이 페이지에 하는 일, 단지와 설정을 다루는 일.
  host.querySelector(".browser-menu").addEventListener("click", async (event) => {
    const tab = held();
    if (!browserWorkspaceCanControl(tab)) return;
    const revision = tab.workspace?.revision;
    const active = activeTabId;
    // 기다린 뒤에는 `currentTarget`이 비어 있다 — 메뉴를 띄운 단추를 미리 쥔다.
    const opener = event.currentTarget;
    const box = opener.getBoundingClientRect();
    // 목록은 문을 열 때마다 새로 읽는다 — 다른 창이 만든 프로필도 이 메뉴의
    // 것이다.
    await refreshBrowserProfiles();
    if (!browserWorkspaceLive(tab) || held() !== tab || !browserWorkspaceCanControl(tab)
      || activeTabId !== active || tab.workspace?.revision !== revision) return;
    const items = [
      { caption: t("browser.profile", "프로필") },
      {
        label: t("browser.profileDefault", "기본"),
        choice: true,
        checked: !tab.profile,
        run: () => {
          if (tab.profile) void reopenBrowserPane(tab, { profile: null });
        },
      },
      ...browserProfiles.map((profile) => ({
        label: profile.name,
        choice: true,
        checked: tab.profile === profile.id,
        run: () => {
          if (tab.profile !== profile.id) void reopenBrowserPane(tab, { profile: profile.id });
        },
      })),
      { separator: true },
      {
        label: browserViewportWords(tab),
        run: () => openBrowserViewportMenu(tab, box, opener),
      },
      {
        label: t("browser.devtools", "개발자 도구"),
        run: () => openBrowserDevtools(tab),
      },
      {
        // 페이지의 오른쪽 누름 메뉴에 선 그 줄과 같은 말, 같은 문이다.
        label: t("browser.menu.openPageOut", "기본 브라우저에서 페이지 열기"),
        disabled: externalBrowserUrl(tab.url) === null,
        run: () => {
          const out = externalBrowserUrl(tab.url);
          if (out) openExternal(out);
        },
      },
      { separator: true },
      {
        label: t("browser.newProfile", "새 프로필…"),
        run: () => askNewBrowserProfile(box, tab),
      },
      {
        label: t("browser.importCookies", "브라우저에서 가져오기…"),
        run: () => void askCookieImport(box, tab.profile ?? null),
      },
      {
        label: t("browser.openSettings", "브라우저 설정…"),
        run: () => {
          setSettingsOpen(true);
          showSettingsPane("browser");
        },
      },
    ];
    openSidebarMenu(box.left, box.bottom + 4, items, opener);
  });
  // Annotate: the same crosshair with Orca's card at the end of it. The
  // BADGE is the send door — the button stays a mode toggle.
  host.querySelector(".browser-annotate").addEventListener("click", (event) => {
    const tab = held();
    if (!tab) return;
    if (event.target.closest(".browser-badge")) {
      void deliverAnnotations(host, tab);
      return;
    }
    toggleBrowserGrab(host, "annotate");
  });
  // 마크업(B02 ②): 캡처가 먼저 오고, 편집기가 판의 자리에 선다.
  host.querySelector(".browser-markup").addEventListener("click", () => {
    const tab = held();
    if (tab) void startBrowserMarkup(tab);
  });
  host.querySelector(".browser-notes-send").addEventListener("click", () => {
    const tab = held();
    if (tab) void deliverAnnotations(host, tab);
  });
  host.querySelector(".browser-notes-clear").addEventListener("click", () => {
    const tab = held();
    if (!tab) return;
    browserAnnotations.delete(tab.label);
    refreshGrabButtons();
  });
  const address = host.querySelector(".browser-address");
  const suggest = host.querySelector(".browser-suggest");
  // What was typed before ↑/↓ began previewing — Esc puts it back (Orca's
  // address bar holds the typed text apart from the previewed one).
  let addressDraft = null;
  let suggestAt = -1;
  const closeSuggest = () => {
    if (suggest.hidden) return;
    suggest.hidden = true;
    suggest.replaceChildren();
    addressDraft = null;
    suggestAt = -1;
    syncBrowserPanes();
  };
  const suggestRows = () => [...suggest.querySelectorAll(".browser-suggest-row")];
  const markSuggest = () => {
    // Row 0 glows even before any arrow — the typed words in the input are
    // that row's own meaning (BrowserAddressBar.tsx:153-157, 241-242).
    const lit = Math.max(suggestAt, 0);
    suggestRows().forEach((row, at) => row.classList.toggle("is-active", at === lit));
  };
  // Selecting a row previews its url into the input; the row without a url
  // is the search row, and picking it is what Enter already does with the
  // typed words — so the input goes back to them and the preview state ends
  // (selectSuggestionAtIndex, BrowserAddressBar.tsx:111-128).
  const selectSuggest = (at) => {
    const row = suggestRows()[at];
    if (!row) return;
    suggestAt = at;
    if (row.dataset.url === undefined) {
      if (addressDraft !== null) address.value = addressDraft;
      addressDraft = null;
    } else {
      if (addressDraft === null) addressDraft = address.value;
      address.value = row.dataset.url;
    }
    markSuggest();
  };
  const paintSuggest = () => {
    const tab = held();
    if (!browserWorkspaceCanControl(tab) || document.activeElement !== address) {
      closeSuggest();
      return;
    }
    // The whole law — empty bar → recents, top action, seven ranked rows,
    // duplicate top dropped — lives in browserSuggestions; this hand only
    // renders what it says.
    const rows = browserSuggestions(address.value, bookmarksOf(tab));
    if (rows.length === 0) {
      closeSuggest();
      return;
    }
    const wasHidden = suggest.hidden;
    suggest.replaceChildren();
    // New letters are the new typed truth — any preview draft is void now.
    addressDraft = null;
    suggestAt = -1;
    for (const one of rows) {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "browser-suggest-row";
      row.innerHTML = icon(one.kind === "search" ? "search" : one.kind === "bookmark" ? "bookmark" : "globe");
      if (one.kind === "bookmark") {
        row.dataset.kind = "bookmark";
        row.setAttribute("aria-label", t("browser.suggest.bookmark", "북마크: {{title}}", { title: one.title || one.url }));
      }
      // Only the search row carries no url — its preview is the typed words.
      if (one.kind !== "search") row.dataset.url = one.url;
      const words = document.createElement("span");
      words.className = "browser-suggest-words";
      words.textContent = one.kind === "visit" || one.kind === "bookmark" ? (one.title || one.url) : one.title;
      row.appendChild(words);
      // The subtitle speaks Orca's: the engine's words on the search row,
      // the url under a titled visit, nothing under a normalized address
      // (subtitle '', browser-address-bar-suggestions.ts:97-116).
      const sub = one.kind === "search" ? one.subtitle
        : (one.kind === "visit" || one.kind === "bookmark") && one.title ? one.url : "";
      if (sub) {
        const where = document.createElement("span");
        where.className = "browser-suggest-url";
        where.textContent = sub;
        row.appendChild(where);
      }
      // mousedown, so the pick lands before the input's blur closes the
      // strip under the pointer.
      row.addEventListener("mousedown", (event) => {
        event.preventDefault();
        const held2 = held();
        if (!held2) return;
        submitBrowserAddress(held2, one.url);
        closeSuggest();
        address.blur();
      });
      suggest.appendChild(row);
    }
    suggest.hidden = false;
    markSuggest();
    if (wasHidden) syncBrowserPanes();
  };
  // 접힌 슬롯의 여백을 눌러도 입력이 열린다 — 짜부라진 입력은 0폭이라
  // 클릭이 슬롯에 앉기 때문이다(원본 form onClick → input.focus(),
  // BrowserAddressBar.tsx:364-365). 관찰자는 focus를 쥔 채 좁아지는 판을
  // 따라간다.
  const addressSlot = host.querySelector(".browser-address-slot");
  browserAddressSlotWatch.observe(addressSlot);
  addressSlot.addEventListener("click", () => address.focus());
  // The whole address on focus — Orca's handleFocus calls select(), because
  // the common next act is replacing it, not appending to it — and focus
  // alone opens the strip (setOpen(true), BrowserAddressBar.tsx:159-169):
  // an empty bar's recent visits stand this way.
  address.addEventListener("focus", () => {
    syncAddressOverlay(host);
    address.select();
    paintSuggest();
  });
  address.addEventListener("input", paintSuggest);
  address.addEventListener("blur", () => {
    // 오버레이는 focus의 것 — 손이 떠나면 입력은 슬롯의 인라인 자리로
    // 돌아간다(shouldOverlayBrowserAddressBar의 focused 항).
    syncAddressOverlay(host);
    closeSuggest();
  });
  address.addEventListener("keydown", (event) => {
    const tab = held();
    if (!tab) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (suggest.hidden) return;
      event.preventDefault();
      event.stopPropagation();
      const rows = suggestRows();
      if (rows.length === 0) return;
      // Row 0 is spoken for by the input itself, so the walk starts there:
      // the first ↓ advances to the next row, and both ends wrap
      // (BrowserAddressBar.tsx:237-246, 249-262).
      const from = Math.max(suggestAt, 0);
      if (event.key === "ArrowDown") {
        selectSuggest(from < rows.length - 1 ? from + 1 : 0);
      } else if (addressDraft === null) {
        // ↑ before any preview wraps to the far end (:252-256).
        selectSuggest(from > 0 ? from - 1 : rows.length - 1);
      } else if (from <= 0) {
        // ↑ at row 0 while previewing restores the typed words (:257-260).
        address.value = addressDraft;
        addressDraft = null;
        suggestAt = -1;
        markSuggest();
      } else {
        selectSuggest(from - 1);
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      submitBrowserAddress(tab, address.value);
      closeSuggest();
      address.blur();
    } else if (event.key === "Escape") {
      event.preventDefault();
      if (!suggest.hidden) {
        // First Esc restores what was typed and puts the list away; the
        // second leaves the bar (Orca's ladder). Held here — bubbling on
        // would reach the window's own Escape ladder, which pulls focus,
        // and a list closed by the FIRST press must leave the bar typing.
        event.stopPropagation();
        if (addressDraft !== null) address.value = addressDraft;
        closeSuggest();
        return;
      }
      address.value = tab.url === BROWSER_BLANK_URL ? "" : (tab.url ?? "");
      address.blur();
    }
  });
}

function submitBrowserAddress(tab, raw) {
  if (!browserWorkspaceCanControl(tab)) return;
  const said = navigableUrlOf(raw);
  if (said === null) return;
  cancelBrowserRetry(tab);
  tab.navFailure = null;
  tab.navigationStopped = false;
  tab.url = said;
  tab.loading = true;
  // A new voyage drops the old page's name from the strip — keeping it would
  // caption the next page with the last one's title.
  tab.pageTitle = null;
  invoke("browser_navigate", browserWorkspaceArgs(tab, { url: said })).catch((error) => {
    // The refusal undoes the optimism: a spinner for a voyage that never
    // left would spin until the next real one.
    tab.loading = false;
    markBrowserFailure(tab);
    if (stillShowing(tab)) paintBrowserView(tab);
    showError(String(error));
  });
  renderTabs();
  if (stillShowing(tab)) paintBrowserView(tab);
}

/* ---- 기기 프레임 맞춤(1-g45) ----
 *
 * CSS에 맡길 수 없는 자리다: 베젤은 가운데 정렬된 flex 상자라 제 높이가
 * 내용으로 정해지고(indefinite), 그 안의 화면이 든 max-height:100%는
 * 명세대로 무시된다 — 화면이 제 원본 픽셀(1080×2400)로 서던 실기기 버그
 * 두 건(Android·iOS)의 전부. 그래서 Orca처럼 판을 재서 픽셀로 말한다
 * (fitDeviceFrameToPane 실측 이식). */

function clampBetween(value, low, high) {
  return Math.min(high, Math.max(low, value));
}

/* 이름이 말하면 이름을 믿고(iPad·iPhone·tablet), 모르는 이름은 화면의
 * 비율로 가른다 — 정사각에 가까우면(0.62~1.62) 태블릿이다. */
function resolveEmulatorFrameKind(deviceName, aspectRatio) {
  if (/ipad|tablet/i.test(deviceName ?? "")) return "tablet";
  if (/iphone/i.test(deviceName ?? "")) return "phone";
  return aspectRatio > 0.62 && aspectRatio < 1.62 ? "tablet" : "phone";
}

/* 첫 그림이 오기 전의 화면꼴. 기기가 제 크기를 말하기 전에도 껍데기는 서야
 * 하므로 — 서지 않으면 사람은 베젤 없는 빈 사각형을 본다 — 꼴마다 하나씩
 * 둔다. 원본은 꼴을 가리지 않고 9:19 하나로 세우지만(`emulator-device-frame-
 * layout.ts:64-65`의 `?? 9 / ?? 19`), 그 값은 아이패드 판을 폰 모양으로 세운다.
 * 첫 그림이 오는 순간 진짜 비율이 이 값을 대체하고, 그때 껍데기는 자리를
 * 지킨 채 비율만 바뀐다. */
const EMULATOR_FALLBACK_ASPECT = Object.freeze({ phone: 9 / 19, tablet: 3 / 4 });

/* 폰 옆구리의 하드웨어 버튼이 앉는 자리 — `top`은 껍데기 높이에 대한 비율,
 * 길이는 그 높이에 비례하되(`ratio`) 제 띠 안에 죈다(`min`/`max`).
 *
 * 값은 실측된 것이고 원본과 일치하므로 한 자도 바꾸지 않는다. 여기로 옮긴
 * 이유는 둘이다: 여덟 개의 무명 숫자가 이름을 얻고, 이 표가 레이아웃마다
 * 새로 태어나지 않는다 — 분할을 끄는 동안 초당 예순 개가 만들어지던 자리다. */
const EMULATOR_SIDE_KEY_SEATS = Object.freeze({
  action: Object.freeze({ top: 0.16, ratio: 0.04, min: 18, max: 34 }),
  "volume-up": Object.freeze({ top: 0.24, ratio: 0.08, min: 34, max: 64 }),
  "volume-down": Object.freeze({ top: 0.33, ratio: 0.08, min: 34, max: 64 }),
  power: Object.freeze({ top: 0.24, ratio: 0.095, min: 42, max: 76 }),
});

/* 기기가 설 수 있는 자리 — 판의 사각형에서 그 판이 입은 여백을 뺀 것.
 *
 * 여백의 값을 여기 적지 않는 이유는 그것이 이미 `--device-stage-inset-*`에
 * 있고, 같은 수를 두 곳에 적으면 한쪽만 고쳐지는 날이 오기 때문이다. 판은
 * 토큰을 padding으로 입고, 이 함수는 입은 것을 되읽는다.
 *
 * `getBoundingClientRect()`가 이미 스타일을 최신으로 만든 뒤이므로 여기의
 * 계산된 값 읽기는 두 번째 리플로를 부르지 않는다. 그리고 이 함수는 프레임마다
 * 아니라 판이 크기를 바꾸거나 화면꼴이 바뀔 때만 돈다. */
function emulatorStageRoom(body) {
  const rect = body.getBoundingClientRect();
  const worn = getComputedStyle(body);
  const inset = (side) => Number.parseFloat(worn.getPropertyValue(`padding-${side}`)) || 0;
  return {
    width: Math.floor(rect.width) - inset("left") - inset("right"),
    height: Math.floor(rect.height) - inset("top") - inset("bottom"),
  };
}

/* contain 수학: 판이 화면꼴보다 넓으면 높이에, 아니면 너비에 맞춘다. */
function fitEmulatorScreenToPane(pane, aspectRatio) {
  if (!pane || pane.width <= 0 || pane.height <= 0 || aspectRatio <= 0) return null;
  if (pane.width / pane.height > aspectRatio) {
    return { width: Math.max(1, pane.height * aspectRatio), height: pane.height };
  }
  return { width: pane.width, height: Math.max(1, pane.width / aspectRatio) };
}

/* 화면 크기에 비례하는 껍데기 치수(실측): 베젤 두께, 폰의 하드웨어 버튼이
 * 설 바깥 여유, 그 버튼의 두께. */
function measureEmulatorChrome(screen, kind) {
  const short = Math.min(screen.width, screen.height);
  return {
    bezel:
      kind === "phone" ? clampBetween(short * 0.021, 7, 15) : clampBetween(short * 0.026, 8, 22),
    hardwareOutset: kind === "phone" ? clampBetween(short * 0.012, 3, 7) : 0,
    sideButtonThickness: kind === "phone" ? clampBetween(short * 0.01, 3, 6) : 0,
  };
}

/* 판 안에 화면과 껍데기가 함께 서도록 맞춘다. 껍데기는 화면 크기에
 * 비례하고 화면은 껍데기를 뺀 자리에 맞으므로 서로를 부른다 — Orca처럼
 * 네 번 되먹여 수렴시킨다. */
function fitEmulatorFrameToPane(pane, aspectRatio, kind) {
  if (!pane || pane.width <= 0 || pane.height <= 0 || aspectRatio <= 0) return null;
  let screen = fitEmulatorScreenToPane(pane, aspectRatio);
  for (let pass = 0; pass < 4; pass += 1) {
    if (!screen) return null;
    const chrome = measureEmulatorChrome(screen, kind);
    screen = fitEmulatorScreenToPane(
      {
        width: Math.max(1, pane.width - chrome.hardwareOutset * 2 - chrome.bezel * 2 - 0.5),
        height: Math.max(1, pane.height - chrome.bezel * 2 - 0.5),
      },
      aspectRatio,
    );
  }
  if (!screen) return null;
  const { bezel, hardwareOutset, sideButtonThickness } = measureEmulatorChrome(screen, kind);
  const short = Math.min(screen.width, screen.height);
  const outerRadius =
    kind === "phone" ? clampBetween(short * 0.135, 44, 92) : clampBetween(short * 0.065, 24, 56);
  const innerRadius =
    kind === "phone"
      ? clampBetween(outerRadius - bezel, 34, 82)
      : clampBetween(outerRadius - bezel * 0.7, 18, 48);
  const shellWidth = screen.width + bezel * 2;
  const shellHeight = screen.height + bezel * 2;
  return {
    kind,
    width: shellWidth + hardwareOutset * 2,
    height: shellHeight,
    shellWidth,
    shellHeight,
    bezel,
    hardwareOutset,
    outerRadius,
    innerRadius,
    sideButtonThickness,
  };
}

/* 판을 재서 껍데기와 화면을 픽셀로 앉힌다 — 스트림 크기를 아직 모르면
 * 인라인을 걷어 CSS 폴백이 서게 둔다. 버튼 자리(실측): 왼쪽에 액션·볼륨
 * 둘, 오른쪽에 전원 — 높이는 껍데기 높이에 비례하고 저마다의 띠 안에
 * 죈다. */
/* 백엔드와 같은 눈금. ios.rs의 LONG_EDGE_QUANTUM_PX와 짝이어야 한다 —
 * 눈금이 어긋나면 보낸 값과 백엔드가 고른 값이 달라져, 매번 다르다고 판단해
 * 헬퍼의 인코더를 계속 다시 만든다. */
const EMULATOR_VIEWPORT_QUANTUM_PX = 64;

/* 드래그가 멈추기를 기다리는 시간. 드래그 한 번은 이 자리를 초당 수십 번
 * 지나가고, 그때마다 보내면 헬퍼가 크기마다 VTCompressionSession을 버리고 새로
 * 만든다. */
const EMULATOR_VIEWPORT_SETTLE_MS = 150;

/* 판이 실제로 칠하는 긴 변 — CSS 상자 × 디스플레이 배율.
 *
 * 배율을 곱하는 것이 핵심이다. 레티나에서 300pt 판은 600픽셀을 칠하고, 300을
 * 보내면 백엔드가 정확히 절반 크기의 그림을 보내 판이 그것을 두 배로 늘려
 * 그린다 — 그게 바로 흐림이다. */
function emulatorViewportLongEdge(layout) {
  const scale = window.devicePixelRatio || 1;
  // 재는 것은 껍데기가 아니라 화면이다 — 베셸은 그림이 앚지 않는 테두리다.
  const width = Math.max(1, layout.shellWidth - layout.bezel * 2);
  const height = Math.max(1, layout.shellHeight - layout.bezel * 2);
  const longEdge = Math.max(width, height) * scale;
  return Math.ceil(longEdge / EMULATOR_VIEWPORT_QUANTUM_PX) * EMULATOR_VIEWPORT_QUANTUM_PX;
}

/* 백엔드에 누가 보고 있는지 알린다 — 값이 바뀔 때만. 스트림이 새로 살아날 때는
 * 지난 스트림의 기억을 지우고 지금 상태를 다시 말한다: 백엔드의 새 제어는
 * '주의 있음'으로 태어나므로, 포인터가 밖에 있는 판은 그 말을 들어야 낮아진다. */
function reportEmulatorAttention(host, engaged) {
  const tab = host?._emulatorTab;
  if (!tab?.stream || tab.engaged === engaged) return;
  tab.engaged = engaged;
  void invoke("set_emulator_stream_engaged", { stream: tab.stream, engaged }).catch(() => {});
}

function emulatorAttentionOf(host) {
  return host.matches(":hover") || host.contains(document.activeElement);
}

/* 백엔드에 판의 크기를 알린다 — 눈금을 넘을 때만, 그리고 손이 멈춘 뒤에. */
function reportEmulatorViewport(tab, layout) {
  if (!tab || tab.kind !== "emulator" || !layout) return;
  const longEdgePx = emulatorViewportLongEdge(layout);
  if (tab.viewportLongEdge === longEdgePx) return;
  // 스트림이 아직 없는 판도 치수는 기억해둔다 — start_emulator_stream이 그걸
  // 실어 보내야 첫 그림부터 제 해상도로 온다.
  tab.viewportLongEdge = longEdgePx;
  if (tab.viewportAt) clearTimeout(tab.viewportAt);
  if (!tab.stream) return;
  tab.viewportAt = setTimeout(() => {
    tab.viewportAt = null;
    if (!tab.stream) return;
    void invoke("set_emulator_stream_viewport", {
      stream: tab.stream,
      viewport: { longEdgePx },
    }).catch(() => {});
  }, EMULATOR_VIEWPORT_SETTLE_MS);
}

function layoutEmulatorScreen(host, tab) {
  const body = host.querySelector(".emulator-body");
  const shell = host.querySelector(".emulator-shell");
  const bezel = host.querySelector(".emulator-bezel");
  const frame = host.querySelector(".emulator-frame");
  const screen = host.querySelector(".emulator-canvas");
  // 기다리는 판은 화면이 설 자리에 같은 치수로 서기 때문에, 치수를 매기는 이곳이
  // 그 판을 세우고 눕히는 곳이기도 하다. 두 화면 가운데 하나라도 보이면 픽셀이
  // 이미 도착한 것이므로 판은 물러난다.
  const waiting = host.querySelector(".emulator-skeleton");
  waiting.hidden = frame.hidden === false || screen.hidden === false;
  const media = [frame, screen, waiting];
  const keys = [...host.querySelectorAll(".emulator-side-key")];
  const size = tab?.screenSize;
  const kind = resolveEmulatorFrameKind(tab?.deviceName, size ? size.width / size.height : 0);
  // 아직 크기를 모르는 판도 껍데기는 세운다 — 기다리는 동안 보이는 것이
  // 빈 사각형이 아니라 그 기기여야 한다.
  const aspect = size ? size.width / size.height : EMULATOR_FALLBACK_ASPECT[kind];
  bezel.classList.toggle("is-tablet", kind === "tablet");
  const layout = fitEmulatorFrameToPane(emulatorStageRoom(body), aspect, kind);
  if (!layout) {
    for (const one of [shell, bezel]) one.removeAttribute("style");
    // 화면에는 내가 얹은 것만 걷는다 — 표식 없이 걷으면 다른 손(하네스의
    // 가짜 프레임 크기 같은)의 인라인까지 걷어 간다.
    for (const one of media) {
      if (one.dataset.fitted === undefined) continue;
      delete one.dataset.fitted;
      one.style.removeProperty("border-radius");
      one.style.removeProperty("width");
      one.style.removeProperty("height");
    }
    for (const key of keys) key.hidden = true;
    return;
  }
  // 재자리가 이곳이므로 판의 크기도 여기서 백엔드에 간다 — 분할 드래그, 창 크기
  // 변경, 사이드바 접기가 전부 이 함수를 지난다.
  reportEmulatorViewport(tab, layout);
  shell.style.width = `${layout.width}px`;
  shell.style.height = `${layout.height}px`;
  // 버튼이 설 왼쪽 여유만큼 베젤을 민다 — 오른쪽 여유는 껍데기 너비가
  // 이미 품고 있다.
  bezel.style.marginLeft = `${layout.hardwareOutset}px`;
  bezel.style.width = `${layout.shellWidth}px`;
  bezel.style.height = `${layout.shellHeight}px`;
  bezel.style.padding = `${layout.bezel}px`;
  bezel.style.borderRadius = `${layout.outerRadius}px`;
  // 잰 내경을 화면이 가득 쓴다 — CSS의 max-*:100%는 축소만 알아서, 내경보다
  // 작은 원본(iOS 120×256 같은)은 그냥 제 크기로 남는다. 베젤이 인라인 px로
  // 선(definite) 동안만 %가 유효하므로 이 두 줄도 layout과 같은 손이 얹고
  // 걷는다.
  for (const one of media) {
    // 위 걷기의 기준 — 이 표식이 있어야 내가 앉힌 인라인이다.
    one.dataset.fitted = "1";
    one.style.borderRadius = `${layout.innerRadius}px`;
    one.style.width = "100%";
    one.style.height = "100%";
  }
  const inset = layout.hardwareOutset - layout.sideButtonThickness;
  for (const key of keys) {
    const seat = EMULATOR_SIDE_KEY_SEATS[key.dataset.key];
    key.hidden =
      layout.kind !== "phone" || !seat || (key.dataset.key === "action" && tab?.platform !== "ios");
    if (!seat) continue;
    key.style.top = `${layout.shellHeight * seat.top}px`;
    key.style.height = `${clampBetween(layout.shellHeight * seat.ratio, seat.min, seat.max)}px`;
    key.style.width = `${layout.sideButtonThickness}px`;
    if (key.dataset.side === "right") key.style.right = `${inset}px`;
    else key.style.left = `${inset}px`;
  }
}

/* 시뮬레이터 거울(1-g28): bytes가 objectURL이 되어 img에 앉고, 앞 프레임의
 * URL은 그 자리에서 해제된다. 입력 capability가 선 기기는 같은 표면의
 * 정규화 좌표·IME 문을 각 플랫폼 어댑터로 보낸다. */
/* Orca의 툴바 실측 그대로(EmulatorPaneToolbar): 기기 글리프+이름, 상태
 * (Connected/Working…/Not connected), 기기 Select, 살아 있으면 Shutdown —
 * 아니면 Attach. Home·Rotate는 backend가 실제 입력 capability를 답한 경우에만
 * 선다 — iOS는 자체 SimulatorKit HID helper, Android는 adb가 그 문이다. */
function buildEmulatorView() {
  const root = document.createElement("div");
  root.className = "emulator-view";
  root.hidden = true;
  const bar = document.createElement("div");
  bar.className = "emulator-toolbar";
  const glyph = document.createElement("span");
  glyph.className = "emulator-glyph";
  glyph.innerHTML = icon("phone");
  const name = document.createElement("span");
  name.className = "emulator-name";
  const status = document.createElement("span");
  status.className = "emulator-status";
  const gap = document.createElement("span");
  gap.className = "emulator-gap";
  const pick = document.createElement("select");
  pick.className = "emulator-pick";
  pick.setAttribute("aria-label", t("emulator.choose", "기기 선택"));
  const power = document.createElement("button");
  power.className = "icon-btn emulator-power";
  power.type = "button";
  const outward = document.createElement("button");
  outward.className = "icon-btn emulator-outward";
  outward.type = "button";
  outward.innerHTML = icon("external");
  labelButton(outward, t("emulator.openApp", "Simulator에서 열기"));
  // Android의 하드웨어 3버튼(Orca BUTTON_KEYCODES) — iOS 미러엔 없다.
  const keys = document.createElement("span");
  keys.className = "emulator-keys";
  keys.hidden = true;
  const install = document.createElement("button");
  install.className = "icon-btn emulator-install";
  install.type = "button";
  install.innerHTML = icon("upload");
  labelButton(install, t("emulator.install", "앱 설치…"));
  const rotate = document.createElement("button");
  rotate.className = "icon-btn emulator-rotate";
  rotate.type = "button";
  rotate.innerHTML = icon("forward");
  labelButton(rotate, t("emulator.rotate", "회전"));
  keys.appendChild(rotate);
  for (const [name, glyphName, label] of [
    ["back", "arrow-left", t("emulator.back", "뒤로")],
    ["home", "circle-dashed", t("emulator.home", "홈")],
    ["recents", "columns", t("emulator.recents", "최근")],
  ]) {
    const key = document.createElement("button");
    key.className = "icon-btn emulator-key";
    key.type = "button";
    key.dataset.button = name;
    key.innerHTML = icon(glyphName);
    labelButton(key, label);
    keys.appendChild(key);
  }
  bar.append(glyph, name, status, gap, keys, install, pick, power, outward);
  const body = document.createElement("div");
  body.className = "emulator-body";
  // 주의(attention): 포인터가 화면 위에 있거나 키보드 포커스가 안에 있는 동안,
  // 그리고 기기 입력(사람의 터치·에이전트의 탭) 직후 몇 초는 헬퍼가 60fps
  // 상한 그대로 밀고, 그 밖에 거울처럼 놓여 있을 때만 12fps다. 2026-09-02
  // 실측 — 애니메이션 배경화면 하나가 1122×2436을 초당 42~50장 밀어 GPU 31%·
  // WindowServer 40%를 먹고 옆 터미널 타자를 버벅이게 했다. 보는 것과 쓰는
  // 것은 다른 값이고, 쓰는 동안의 매끄러움은 시뮬레이터 그대로다.
  for (const [name, engaged] of [
    ["pointerenter", true],
    ["pointerleave", false],
    ["focusin", true],
    ["focusout", false],
  ]) {
    body.addEventListener(name, () => reportEmulatorAttention(root, engaged));
  }
  // 껍데기 한 겹(1-g45): 레이아웃이 잰 픽셀은 여기 앉고, 폰 옆구리의
  // 하드웨어 버튼 장식이 베젤 밖 여유에 선다.
  const shell = document.createElement("div");
  shell.className = "emulator-shell";
  const bezel = document.createElement("div");
  bezel.className = "emulator-bezel";
  const frame = document.createElement("img");
  frame.className = "emulator-frame";
  frame.alt = "";
  frame.hidden = true;
  frame.draggable = false;
  bezel.appendChild(frame);
  // H264 터널이 서면 그림은 여기 앉는다(1-g35) — <img>는 screencap의 자리고,
  // 둘 중 하나만 보인다.
  const screen = document.createElement("canvas");
  screen.className = "emulator-canvas";
  screen.hidden = true;
  bezel.appendChild(screen);
  /* 화면이 아직 오지 않은 동안 그 자리를 지키는 판(1-g45). 안내 글귀는 몸통 아래에
   * 서므로 화면이 설 자리는 비어 있게 되는데, 거기에 화면과 똑같은 치수의 판을
   * 세워 두면 첫 프레임이 도착할 때 자리가 흔들리지 않는다. */
  const waiting = document.createElement("div");
  waiting.className = "emulator-skeleton";
  bezel.appendChild(waiting);
  shell.appendChild(bezel);
  // 폰 껍데기의 실제 하드웨어 입력. 모양과 누름은 같은 요소가 소유해
  // 레이아웃을 복제하지 않고 iOS HID/Android keyevent로만 갈라진다.
  for (const [name, side, label] of [
    ["action", "left", t("emulator.action", "동작 버튼")],
    ["volume-up", "left", t("emulator.volumeUp", "음량 높이기")],
    ["volume-down", "left", t("emulator.volumeDown", "음량 낮추기")],
    ["power", "right", t("emulator.power", "전원")],
  ]) {
    const key = document.createElement("button");
    key.className = "emulator-side-key";
    key.type = "button";
    key.dataset.key = name;
    key.dataset.side = side;
    labelButton(key, label);
    key.hidden = true;
    shell.appendChild(key);
  }
  const note = document.createElement("div");
  note.className = "emulator-note";
  note.textContent = t("emulator.waking", "기기를 깨우는 중…");
  body.append(shell, note);
  root.append(bar, body);
  return root;
}

const EMULATOR_INPUT_ERROR_THROTTLE_MS = 5_000;

/* 글자가 아닌 키가 기기에서 불리는 이름. 표를 모듈에 두는 이유는 이것이
 * 상수이기 때문이다 — 핸들러 안에 두면 사람이 누르는 키마다 표가 하나씩
 * 태어난다. */
const EMULATOR_NAMED_KEYS = Object.freeze({
  Enter: "enter",
  Backspace: "del",
  Delete: "forward_del",
  Escape: "escape",
  Tab: "tab",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
});

function emulatorErrorMessage(key) {
  if (key === "emulator.inputFailed") return t("emulator.inputFailed", "에뮬레이터에 입력을 보내지 못했습니다.");
  if (key === "emulator.shutdownFailed") return t("emulator.shutdownFailed", "에뮬레이터를 종료하지 못했습니다.");
  if (key === "emulator.installFailed") return t("emulator.installFailed", "앱을 설치하지 못했습니다.");
  return t("emulator.connectionFailed", "에뮬레이터에 연결하지 못했습니다.");
}

/* 부팅 자막이 흐른 초를 고쳐 쓰는 주기(D6). */
const EMULATOR_BOOT_CAPTION_TICK_MS = 1_000;

/* 「부팅 중 · <기기> · n초」.
 *
 * 기기 이름은 스트림이 답해야 오는데(콜드 부팅이면 그게 수십 초다) 자막은
 * 판이 서는 순간 서야 하므로, 아직 이름이 없는 동안은 이름 칸이 없는 쪽을
 * 말한다 — 빈 칸에 가운뎃점만 남는 「부팅 중 ·  · 3초」가 되지 않게. */
function emulatorBootWords(tab, now = Date.now()) {
  const seconds = Math.max(0, Math.round((now - tab.bootingSince) / 1_000));
  const device = tab.deviceName || tab.deviceId || "";
  return device
    ? t("emulator.booting", "부팅 중 · {{device}} · {{seconds}}초", { device, seconds })
    : t("emulator.bootingUnnamed", "부팅 중 · {{seconds}}초", { seconds });
}

/* 이 탭이 제 말을 써도 되는 쪽지 칸, 아니면 null.
 *
 * 한 그룹의 에뮬레이터 화면은 그 그룹의 탭들이 나눠 쓰고, 그룹 0은 모든
 * 체크아웃의 것이다 — 다른 체크아웃에 선 거울(t-6379)도 같은 번호를 든다.
 * 다른 탭이 잡고 있는 화면에 자막이나 쪽지를 쓰면 사람이 보는 기기 밑에
 * 남의 기기 말이 선다. 임자가 없는 화면은 받는다 — 프레임이 그러듯
 * (`receiveEmulatorFrame`). */
function emulatorNoteOf(tab) {
  const host = groupOf(tab.pane)?.emulatorView;
  if (!host || (host._emulatorTab && host._emulatorTab !== tab)) return null;
  return host.querySelector(".emulator-note");
}

/* 자막을 지금 한 번 쓴다 — 부팅 중인 탭에만. */
function paintEmulatorBootCaption(tab) {
  if (tab.bootingSince == null) return;
  const note = emulatorNoteOf(tab);
  if (!note) return;
  note.textContent = emulatorBootWords(tab);
  note.hidden = false;
}

/* 자막을 세운다: 지금 한 번, 그리고 1초마다.
 *
 * 판이 서는 그 턴에 불리므로 첫 글자는 프레임 하나 안에 선다 — 스트림이
 * 대답하기를 기다리면 콜드 부팅 동안 판이 빈칸으로 남는다(실측 42.3 s). */
function standEmulatorBootCaption(tab) {
  dropEmulatorBootCaption(tab);
  tab.bootingSince = Date.now();
  paintEmulatorBootCaption(tab);
  tab.bootCaptionAt = setInterval(() => {
    if (!tabs.includes(tab) || tab.live) dropEmulatorBootCaption(tab);
    else paintEmulatorBootCaption(tab);
  }, EMULATOR_BOOT_CAPTION_TICK_MS);
}

/* 자막을 눕힌다 — 첫 프레임, 다른 소식, 닫힌 탭. */
function dropEmulatorBootCaption(tab) {
  if (tab.bootCaptionAt) clearInterval(tab.bootCaptionAt);
  tab.bootCaptionAt = null;
  tab.bootingSince = null;
}

/* 판 아래 한 줄이 자막 말고 다른 말을 한다 — 실패든 복구든 꺼짐이든.
 *
 * 네 자리가 저마다 세 줄로 같은 일을 적고 있었고, 자막이 붙은 지금은 그
 * 세 줄에 「자막을 먼저 눕힌다」가 더해진다. 빠뜨린 한 자리는 1초 뒤 자막이
 * 그 소식을 덮어쓰는 것으로 나타난다. */
function sayInEmulatorNote(tab, words) {
  dropEmulatorBootCaption(tab);
  const note = emulatorNoteOf(tab);
  if (!note) return;
  note.textContent = words;
  note.hidden = false;
}

/* 기기가 판 아래에서 사라졌다는 한 낱말. 쪽지도, 거절당한 탭도 이것을 들고
 * 오므로 두 자리가 서로 다른 말을 할 수 없다(백엔드 `EmulatorNoteCode::code`). */
const EMULATOR_DEVICE_OFFLINE = "device-offline";

function emulatorNoteMessage(code, fallback = "") {
  if (code === EMULATOR_DEVICE_OFFLINE) return t("emulator.deviceOffline", "기기가 꺼졌습니다 — 다시 켜지면 이어집니다.");
  if (code === "frame-unavailable") return t("emulator.frameUnavailable", "화면이 오지 않습니다. 기기가 멈춰 있으면 재부팅해 보세요.");
  if (code === "stream-ended") return t("emulator.streamEnded", "화면 연결이 종료됐습니다.");
  if (code === "video-start-failed") return t("emulator.videoStartFailed", "Android 비디오 인코더를 시작하지 못했습니다.");
  return fallback;
}

/* 사람이 친 글을 실은 요청이 실패하면 로그에는 실패했다는 사실만 적는다
 * (t-11740). Android는 그 글을 기기의 셸(`adb shell input text`)에 넘기고,
 * 셸의 오류는 친 글의 조각을 그대로 되돌려 준다 — 그 오류를 통째로 적던
 * 창 로그는 사람의 글을 남겼다. 토스트는 원래 고정 문장이다. */
const EMULATOR_TYPED_FAILURE = "typed text was not delivered; the device's answer is withheld because it quotes the text";

function reportEmulatorError(tab, error, key, throttle = false) {
  const detail = String(error);
  const message = emulatorErrorMessage(key);
  const now = Date.now();
  if (!throttle || !tab || now - (tab.inputErrorAt ?? 0) >= EMULATOR_INPUT_ERROR_THROTTLE_MS) {
    if (tab) tab.inputErrorAt = now;
    void invoke("log_window_error", { message: `emulator: ${detail}` }).catch(() => {});
    showError(message);
  }
  return message;
}

/* 한 탭이 가리키는 기기의 문. 안드로이드는 실행 중인 serial로, iOS는 udid로
 * 불린다 — 그 한 줄의 갈림이 이 블록에 아홉 번 적혀 있었다. */
function emulatorDoor(tab) {
  return tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
}

/* 그 기기에 낱말 하나를 보낸다.
 *
 * 명령의 이름은 플랫폼이 앞에 붙은 같은 동사이고, 실패는 어느 자리에서 나든
 * 같은 문장으로 말한다. 그 두 가지가 여덟 자리에 저마다 다른 줄바꿈으로
 * 적혀 있었고, 그중 하나만 고쳐지는 날이 오는 것이 이 함수가 막는 일이다. */
function sendEmulatorInput(tab, verb, extra = {}, { throttle = false } = {}) {
  const prefix = tab.platform === "android" ? "android" : "ios";
  return invoke(`${prefix}_${verb}`, { ...emulatorDoor(tab), ...extra }).catch((error) => {
    /* 기기가 꺼져서 거절된 입력은 「보내지 못했습니다」가 아니다 — 거절이
     * 쪽지의 코드를 그대로 들고 오므로, 판 아래에 이미 서 있는 그 문장을
     * 다시 말한다. 토스트를 띄우면 펌프가 조용히 기다리는 동안 사람은 제
     * 손이 고장 난 줄 안다. */
    if (String(error).includes(EMULATOR_DEVICE_OFFLINE)) {
      sayInEmulatorNote(tab, emulatorNoteMessage(EMULATOR_DEVICE_OFFLINE));
      return undefined;
    }
    return reportEmulatorError(
      tab, verb === "text" ? EMULATOR_TYPED_FAILURE : error, "emulator.inputFailed", throttle,
    );
  });
}

/* 이 판이 지금 만질 수 있는 탭 — 아니면 아무것도 아니다. 일곱 자리가 같은
 * 세 조건을 물었다. (설치 버튼의 `appWorking`과 옆 버튼의 `disabled`는 이
 * 물음이 아니므로 그 자리에 그대로 남는다.) */
function liveEmulatorTab(host) {
  const tab = host._emulatorTab;
  return tab && tab.interactive && tab.live ? tab : null;
}

/* 버튼이 제 이름을 두 번 말한다 — 손끝의 말풍선에게 한 번, 보조기술에게 한 번.
 * 두 번 말하는 것은 맞지만 두 곳에 적을 일은 아니다. */
function labelButton(node, text) {
  node.dataset.tip = text;
  node.setAttribute("aria-label", text);
}

/* 그룹≠0의 판은 템플릿의 clone이라 리스너가 없다 — 브라우저 뷰의
 * `wireBrowserHost` 관용구 그대로, 첫 paint가 배선한다(중복 없음). */
function wireEmulatorHost(host) {
  if (host._emulatorWired) return;
  host._emulatorWired = true;
  // 프레임 그림의 디코드는 비동기로 — 초당 수십 장이 앉는 <img>이고, 동기
  // 디코드는 그 모두를 메인 스레드의 페인트에 얹는다. 에이전트 넷이 도는
  // 창에서 그 스레드는 이미 바쁘고, 여기서 밀린 만큼이 곧 미러의 프레임이다.
  host.querySelector(".emulator-frame").decoding = "async";
  host.querySelector(".emulator-outward").addEventListener("click", () => {
    const tab = host._emulatorTab;
    if (!tab || tab.platform !== "ios") return;
    void invoke("open_mobile_emulator", { udid: tab.udid }).catch((error) =>
      reportEmulatorError(
        tab,
        error,
        "emulator.connectionFailed",
      ),
    );
  });
  const pick = host.querySelector(".emulator-pick");
  pick.addEventListener("change", () => {
    const tab = host._emulatorTab;
    if (!tab || !pick.value) return;
    const [platform, ...rest] = pick.value.split(":");
    const id = rest.join(":");
    if (platform === tab.platform && id === (tab.deviceId ?? tab.udid)) return;
    void switchEmulatorDevice(tab, platform, id);
  });
  host.querySelector(".emulator-power").addEventListener("click", () => {
    const tab = host._emulatorTab;
    if (!tab) return;
    if (tab.live) void shutdownEmulatorTab(tab);
    else void attachEmulatorTab(tab);
  });
  host.querySelector(".emulator-install").addEventListener("click", async () => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live || tab.appWorking) return;
    const epoch = tab.emulatorEpoch ?? 0;
    tab.appWorking = true;
    paintEmulatorView(tab);
    try {
      const path = await invoke("choose_emulator_app", { platform: tab.platform });
      if (!path) return;
      if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch || !tab.live) return;
      const prefix = tab.platform === "android" ? "android" : "ios";
      await invoke(`${prefix}_install_app`, {
        ...emulatorDoor(tab),
        path,
        reinstall: tab.platform === "android",
      });
      toast(t("emulator.installDone", "앱을 설치했습니다"), "done");
    } catch (error) {
      reportEmulatorError(tab, error, "emulator.installFailed");
    } finally {
      tab.appWorking = false;
      if (tabs.includes(tab)) paintEmulatorView(tab);
    }
  });
  for (const key of host.querySelectorAll(".emulator-key")) {
    key.addEventListener("click", () => {
      const tab = liveEmulatorTab(host);
      if (!tab) return;
      const name = key.dataset.button;
      if (tab.platform === "ios" && name !== "home") return;
      void sendEmulatorInput(tab, "button", { name });
    });
  }
  host.querySelector(".emulator-rotate").addEventListener("click", () => {
    const tab = liveEmulatorTab(host);
    if (!tab) return;
    tab.rotation = tab.rotation === 1 ? 0 : 1;
    void sendEmulatorInput(tab, "rotate", { rotation: tab.rotation });
  });
  for (const key of host.querySelectorAll(".emulator-side-key")) {
    key.addEventListener("click", () => {
      const tab = liveEmulatorTab(host);
      if (!tab || key.disabled) return;
      const name = key.dataset.key;
      if (tab.platform === "android" && name === "action") return;
      void sendEmulatorInput(tab, "button", { name });
    });
  }
  // 화면을 만지면 그 손이 기기에 닿는다 — 그 화면은 screencap의 <img>이거나
  // H264 터널의 <canvas>다(1-g35). 어느 쪽이 앞에 서 있든 손은 같으므로 둘 다
  // 같은 손을 맨다.
  bindEmulatorTouch(host, host.querySelector(".emulator-frame"));
  bindEmulatorTouch(host, host.querySelector(".emulator-canvas"));
  // 미러가 활성일 때의 타이핑은 플랫폼 어댑터 하나로 흘러간다. 글자는 text,
  // 엔터·백스페이스는 HID/keyevent 버튼이다.
  host._emulatorKeydown = (event) => {
    const tab = liveEmulatorTab(host);
    if (!tab) return;
    const named = EMULATOR_NAMED_KEYS[event.key];
    if (named) {
      void sendEmulatorInput(tab, "button", { name: named }, { throttle: true });
    } else if (event.key.length === 1 && !event.metaKey && !event.ctrlKey) {
      void sendEmulatorInput(tab, "text", { text: event.key }, { throttle: true });
    } else {
      return;
    }
    event.preventDefault();
    event.stopImmediatePropagation?.();
  };
  // 판이 늘고 줄면 화면도 다시 잰다 — Orca처럼 rAF로 한 박자에 한 번만
  // (분할 드래그가 프레임마다 발화해도 계산은 그리기 박자를 따른다).
  let refitAt = null;
  host._emulatorResizeObserver = new ResizeObserver(() => {
    if (refitAt !== null) cancelAnimationFrame(refitAt);
    refitAt = requestAnimationFrame(() => {
      refitAt = null;
      if (host._emulatorTab) layoutEmulatorScreen(host, host._emulatorTab);
    });
  });
  host._emulatorResizeObserver.observe(host.querySelector(".emulator-body"));
}

const EMULATOR_WHEEL_GESTURE_IDLE_MS = 80;
const EMULATOR_WHEEL_MAX_TRAVEL = 0.65;

/* 한 표면에 손을 매단다: 누른 점과 뗀 점이 같으면 탭, 멀면
 * 스와이프 — 좌표는 그 표면 안에서 정규화(0..1)한다. */
function bindEmulatorTouch(host, surface) {
  const normal = (event) => {
    const rect = surface.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return null;
    return {
      x: Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width)),
      y: Math.min(1, Math.max(0, (event.clientY - rect.top) / rect.height)),
    };
  };
  let down = null;
  const pointers = new Map();
  let pointerContext = null;
  let multiTouch = null;
  let wheel = null;
  /* iOS 한 손가락은 실시간으로 중계된다 — begin이 누르는 순간에, move가
   * 움직이는 동안에, end가 놓는 순간에 기기로 간다. 놓을 때 260ms짜리
   * 스와이프 하나로 재생하던 옛 길은 두 가지를 부쉈다: 기기는 제스처가 다
   * 끝난 뒤에야 듣기 시작했고(홈을 끄는 손과 화면이 따로 놀았다 — "색이
   * 덮어지는것같고"의 절반은 뜻하지 않게 뽑힌 Spotlight/앱 보관함의 블러다),
   * 그 재생이 헬퍼의 한 줄 서기를 통째로 차지하는 동안 프레임 요청까지 뒤에
   * 줄을 섰다("체감상 시뮬레이터에 비해 현저히 느려"). 속도의 뜻도 이제
   * 사람의 손이다 — 천천히 끌면 천천히 끌린다.
   *
   * 사슬 하나로 순서를 지킨다: invoke는 도착 순서를 약속하지 않으므로, end가
   * move를 앞지르면 기기에 손가락이 낀다. move는 사슬에 하나만 태우고 보낼
   * 때 마지막 좌표를 읽는다 — 밀린 중간 좌표는 버려지는 것이 맞다. */
  let iosTouch = null;
  let touchChain = Promise.resolve();
  const sendTouchPhase = (stream, phase, point) => {
    touchChain = touchChain
      .then(() =>
        invoke("ios_touch", {
          udid: stream.udid,
          phase,
          x: point.x,
          y: point.y,
        }),
      )
      .catch((error) => {
        const tab = host._emulatorTab;
        if (tab) reportEmulatorError(tab, error, "emulator.inputFailed", true);
      });
  };
  const queueTouchMove = (stream) => {
    if (stream.moveQueued) return;
    stream.moveQueued = true;
    touchChain = touchChain
      .then(() => {
        stream.moveQueued = false;
        if (iosTouch !== stream) return undefined;
        return invoke("ios_touch", {
          udid: stream.udid,
          phase: "move",
          x: stream.last.x,
          y: stream.last.y,
        });
      })
      .catch(() => {
        stream.moveQueued = false;
      });
  };
  /* 시작한 터치는 반드시 끝난다 — end를 잃은 begin은 기기에 낀 손가락이고,
   * 낀 홈 제스처는 화면 전체를 반쯤 뽑힌 블러로 덮는다. 그래서 end는 문맥이
   * 어긋나도(기기를 갈아탔어도) begin이 갔던 그 udid로 간다. */
  const endIosTouch = (point = null) => {
    if (!iosTouch) return;
    const stream = iosTouch;
    iosTouch = null;
    if (point) stream.last = point;
    sendTouchPhase(stream, "end", stream.last);
  };
  const contextFor = (tab) => ({
    tab,
    epoch: tab.emulatorEpoch ?? 0,
    platform: tab.platform,
    udid: tab.udid,
  });
  const contextMatches = (context, tab) =>
    Boolean(context) && context.tab === tab && context.epoch === (tab?.emulatorEpoch ?? 0) &&
    context.platform === tab?.platform && context.udid === tab?.udid;
  const clearPointers = () => {
    endIosTouch();
    down = null;
    multiTouch = null;
    pointerContext = null;
    pointers.clear();
  };
  surface.addEventListener("pointerdown", (event) => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live) return;
    if (pointerContext && !contextMatches(pointerContext, tab)) clearPointers();
    pointerContext ??= contextFor(tab);
    const point = normal(event);
    if (point) {
      const pointerId = event.pointerId ?? 0;
      pointers.set(pointerId, point);
      if (tab.platform === "ios" && pointers.size === 2) {
        // 둘째 손가락이 오면 흐르던 한 손가락은 그 자리에서 든다 — 두 손가락
        // 제스처는 새로 시작하는 것이고, 기기에 낀 첫 손가락 위에 얹는 것이
        // 아니다.
        endIosTouch();
        const pair = [...pointers.entries()];
        multiTouch = {
          ids: [pair[0][0], pair[1][0]],
          start: [pair[0][1], pair[1][1]],
          current: [pair[0][1], pair[1][1]],
        };
        down = null;
      } else if (pointers.size === 1) {
        if (tab.platform === "ios") {
          iosTouch = { pointerId, udid: tab.udid, last: point, moveQueued: false };
          sendTouchPhase(iosTouch, "begin", point);
        } else {
          down = { pointerId, point };
        }
      }
      try {
        surface.setPointerCapture?.(event.pointerId);
      } catch {
        // Synthetic accessibility/test pointers have no native capture slot.
      }
    }
    keySink.focus();
  });
  surface.addEventListener("pointermove", (event) => {
    const pointerId = event.pointerId ?? 0;
    if (!pointers.has(pointerId)) return;
    const point = normal(event);
    if (!point) return;
    pointers.set(pointerId, point);
    if (iosTouch && iosTouch.pointerId === pointerId) {
      iosTouch.last = point;
      queueTouchMove(iosTouch);
    }
    if (multiTouch) {
      multiTouch.current = multiTouch.ids.map((id, index) => pointers.get(id) ?? multiTouch.current[index]);
    }
  });
  surface.addEventListener("pointerup", (event) => {
    const tab = host._emulatorTab;
    const pointerId = event.pointerId ?? 0;
    const point = normal(event);
    if (point && pointers.has(pointerId)) pointers.set(pointerId, point);
    if (multiTouch && contextMatches(pointerContext, tab) && tab?.platform === "ios" && tab.interactive && tab.live) {
      multiTouch.current = multiTouch.ids.map((id, index) => pointers.get(id) ?? multiTouch.current[index]);
      const [start1, start2] = multiTouch.start;
      const [end1, end2] = multiTouch.current;
      void invoke("ios_multi_touch", {
        udid: tab.udid,
        x1: start1.x, y1: start1.y,
        x2: start2.x, y2: start2.y,
        x3: end1.x, y3: end1.y,
        x4: end2.x, y4: end2.y,
        ms: 260,
      }).catch((error) => reportEmulatorError(tab, error, "emulator.inputFailed"));
      clearPointers();
      return;
    }
    pointers.delete(pointerId);
    // 흐르던 iOS 손가락은 여기서 든다 — 문맥이 어긋났어도(기기를 갈아탔어도)
    // end는 간다: begin이 갔던 기기에 손가락이 끼는 것이 더 나쁜 결과다.
    if (iosTouch && iosTouch.pointerId === pointerId) {
      endIosTouch(point ?? null);
      if (pointers.size === 0) pointerContext = null;
      return;
    }
    if (!contextMatches(pointerContext, tab) || !tab?.interactive || !tab.live || !down || down.pointerId !== pointerId) {
      if (pointers.size === 0 || !contextMatches(pointerContext, tab)) clearPointers();
      return;
    }
    const up = point ?? down.point;
    const far = Math.hypot(up.x - down.point.x, up.y - down.point.y) > 0.02;
    const prefix = tab.platform === "android" ? "android" : "ios";
    const target = tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
    if (far) {
      void invoke(`${prefix}_swipe`, {
        ...target,
        x1: down.point.x, y1: down.point.y, x2: up.x, y2: up.y, ms: 260,
      }).catch((error) => reportEmulatorError(
        tab, error, "emulator.inputFailed",
      ));
    } else {
      void invoke(`${prefix}_tap`, { ...target, x: down.point.x, y: down.point.y }).catch((error) =>
        reportEmulatorError(tab, error, "emulator.inputFailed"),
      );
    }
    down = null;
    if (pointers.size === 0) pointerContext = null;
  });
  surface.addEventListener("pointercancel", (event) => {
    const pointerId = event.pointerId ?? 0;
    pointers.delete(pointerId);
    if (iosTouch && iosTouch.pointerId === pointerId) endIosTouch();
    if (down?.pointerId === pointerId) down = null;
    if (multiTouch?.ids.includes(pointerId)) {
      clearPointers();
    } else if (pointers.size === 0) {
      pointerContext = null;
    }
  });
  surface.addEventListener("wheel", (event) => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live) return;
    const start = normal(event);
    const rect = surface.getBoundingClientRect();
    if (!start || rect.width === 0 || rect.height === 0) return;
    event.preventDefault();
    if (wheel && !contextMatches(wheel.context, tab) && wheel.timer !== null) {
      clearTimeout(wheel.timer);
    }
    if (!wheel || !contextMatches(wheel.context, tab)) {
      wheel = { start, dx: 0, dy: 0, timer: null, context: contextFor(tab) };
    }
    wheel.dx += event.deltaX / rect.width;
    wheel.dy += event.deltaY / rect.height;
    if (wheel.timer !== null) clearTimeout(wheel.timer);
    wheel.timer = setTimeout(() => {
      const pending = wheel;
      wheel = null;
      const current = host._emulatorTab;
      if (!pending || !contextMatches(pending.context, current) || !tab.live) return;
      const travel = (value) => Math.max(-EMULATOR_WHEEL_MAX_TRAVEL, Math.min(EMULATOR_WHEEL_MAX_TRAVEL, value));
      const end = {
        x: Math.max(0, Math.min(1, pending.start.x - travel(pending.dx))),
        y: Math.max(0, Math.min(1, pending.start.y - travel(pending.dy))),
      };
      if (Math.hypot(end.x - pending.start.x, end.y - pending.start.y) < 0.01) return;
      const prefix = tab.platform === "android" ? "android" : "ios";
      const target = tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
      void invoke(`${prefix}_swipe`, {
        ...target,
        x1: pending.start.x,
        y1: pending.start.y,
        x2: end.x,
        y2: end.y,
        ms: 160,
      }).catch((error) => reportEmulatorError(tab, error, "emulator.inputFailed"));
    }, EMULATOR_WHEEL_GESTURE_IDLE_MS);
  }, { passive: false });
}

function paintEmulatorView(tab) {
  const host = docHost(tab.pane, "emulator");
  wireEmulatorHost(host);
  host._emulatorTab = tab;
  host.querySelector(".emulator-name").textContent = tab.deviceName ?? "";
  const status = host.querySelector(".emulator-status");
  // 낱말 옆의 점은 같은 세 갈래를 형태로 되풀이한다. 색만으로 말하지 않기 위한
  // 것이므로(`docs/design/direction.md` 1항) 낱말과 다른 판단에서 나오면 안 되고,
  // 그래서 갈래를 한 번만 정해 낱말과 점이 함께 그것을 읽는다.
  status.dataset.state = tab.working ? "working" : tab.live ? "live" : "off";
  status.textContent = tab.working
    ? t("emulator.working", "작업 중…")
    : tab.live
      ? t("emulator.connected", "연결됨")
      : t("emulator.detached", "연결 안 됨");
  const power = host.querySelector(".emulator-power");
  power.innerHTML = icon(tab.live ? "circle-x" : "forward");
  const said = tab.live
    ? t("emulator.shutdown", "에뮬레이터 끄기")
    : t("emulator.attach", "연결");
  labelButton(power, said);
  power.disabled = tab.working === true || tab.appWorking === true;
  const install = host.querySelector(".emulator-install");
  const installLabel = tab.appWorking
    ? t("emulator.installing", "앱을 설치하는 중…")
    : t("emulator.install", "앱 설치…");
  labelButton(install, installLabel);
  install.disabled = !tab.interactive || !tab.live || tab.appWorking === true;
  const keys = host.querySelector(".emulator-keys");
  keys.hidden = !tab.interactive;
  host.querySelector(".emulator-rotate").hidden = !tab.interactive;
  for (const key of host.querySelectorAll(".emulator-key")) {
    key.hidden = !tab.interactive || (tab.platform === "ios" && key.dataset.button !== "home");
  }
  for (const key of host.querySelectorAll(".emulator-side-key")) {
    key.disabled = !tab.interactive || !tab.live;
  }
  host.querySelector(".emulator-outward").hidden = tab.platform !== "ios";
  const canTouch = tab.interactive === true && tab.live;
  const frame = host.querySelector(".emulator-frame");
  frame.classList.toggle("is-interactive", canTouch);
  host.querySelector(".emulator-canvas").classList.toggle("is-interactive", canTouch);
  const pick = host.querySelector(".emulator-pick");
  pick.disabled = tab.working === true || tab.appWorking === true;
  if (document.activeElement !== pick) {
    const fleet = Array.isArray(mobileEmulatorList) ? mobileEmulatorList : [];
    const signature = JSON.stringify(fleet.map(({ platform, id, name }) => [platform, id, name]));
    if (pick._painted !== signature) {
      pick._painted = signature;
      pick.replaceChildren(...fleet.map((device) => {
        const option = document.createElement("option");
        option.value = `${device.platform}:${device.id}`;
        option.textContent = device.name + (device.platform === "android" ? " · Android" : "");
        return option;
      }));
    }
    pick.value = `${tab.platform}:${tab.deviceId ?? tab.udid ?? ""}`;
  }
  // 첫 프레임이 `live` 를 세우는 곳이 바로 여기다 — 그러니 자막이 눕는
  // 자리도 여기고, 그림이 아직 없는 동안은 이 판을 다시 그릴 때마다 자막이
  // 제 자리에 남는다(판을 갈아 끼우면 note 는 새 것이다).
  if (tab.live) dropEmulatorBootCaption(tab);
  else paintEmulatorBootCaption(tab);
  // 프레임 베젤은 이름이 말하는 꼴을 입고, 화면은 판을 재서 앉는다(1-g45).
  layoutEmulatorScreen(host, tab);
}

/* 기기 갈아타기: 옛 펌프를 멈추고 고른 기기로 새 스트림 — 탭은 그대로,
 * 이름표만 그 기기의 것이 된다.
 *
 * `focus`는 이 여는 일이 화면을 가져가도 되는가다. 에이전트의 자동 열기는
 * 체크아웃과 무관하게 안 된다. 같은 기기의 스트림이 이미 있어 그 탭으로
 * 합쳐질 때도 사람의 화면과 입력 수신자를 유지한다.
 *
 * `borrower`는 이 여는 일을 부탁한 에이전트의 판이다(t-6336) — 에이전트의
 * open만 싣는다. 백엔드는 이 시작이 기기를 부팅했을 때만 그 판에 빌려 준
 * 것으로 적고, 그 판의 일이 끝나면 끈다. 사람이 고른 기기, 사람이 다시 붙인
 * 기기는 누구의 빌림도 아니다. */
async function switchEmulatorDevice(tab, platform, id, { focus = true, borrower = null } = {}) {
  const epoch = (tab.emulatorEpoch ?? 0) + 1;
  tab.emulatorEpoch = epoch;
  tab.working = true;
  tab.live = false;
  if (stillShowing(tab)) paintEmulatorView(tab);
  // 자막은 여기서 선다(D6) — 판이 서는 것과 같은 턴이고, 기기를 갈아타도
  // 새 기기의 초부터 다시 센다.
  standEmulatorBootCaption(tab);
  const previous = tab.stream;
  dropEmulatorBinaryDoor(tab);
  tab.video = false;
  tab.streamPaused = undefined;
  // 크기도 옛 기기의 것이다 — 새 기기의 첫 그림이 제 크기를 다시 잰다(1-g45).
  tab.screenSize = null;
  await teardownEmulatorStream(previous);
  let failure = null;
  const binaryDoor = makeEmulatorBinaryDoor(
    "frame",
    platform === "android" ? "image/png" : "image/jpeg",
  );
  try {
    // 기기를 대지 않고 부를 수 있다 — 새 탭이 그 길로 온다. 그때 고르는 일은
    // 백엔드의 몫이고(부팅된 것 우선), 창은 그것이 답한 이름을 입는다.
    const lent = borrower === null ? {} : { borrower };
    const said =
      platform === "android"
        ? await invoke("start_android_stream", {
            ...(id ? { avd: id } : {}),
            ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
            ...lent,
          })
        : await invoke("start_emulator_stream", {
            ...(id ? { udid: id } : {}),
            ...(tab.viewportLongEdge ? { viewport: { longEdgePx: tab.viewportLongEdge } } : {}),
            ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
            ...lent,
          });
    if (tab.emulatorEpoch !== epoch || !tabs.includes(tab)) {
      binaryDoor?.dispose();
      if (said?.stream) void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
      return;
    }
    const existing = said?.reused
      ? tabs.find((one) => one !== tab && one.kind === "emulator" && one.stream === said.stream)
      : null;
    if (existing) {
      // The backend has already handed frames to this request's channel.
      // Keep that channel on the surviving tab before removing the temporary
      // tab. A normal close would also move the main document's keyboard.
      dropEmulatorBinaryDoor(existing);
      existing.binaryDoor = binaryDoor;
      binaryDoor?.bind(said.stream);
      dropTab(tab.id);
      if (focus) setActiveTab(existing.id);
      syncEmulatorStreamVisibility();
      return;
    }
    tab.platform = platform;
    tab.stream = said.stream;
    binaryDoor?.bind(said.stream);
    tab.binaryDoor = binaryDoor;
    // iOS: udid IS the device id. Android: the device id is the AVD name, and
    // `udid` becomes the running serial the input doors need.
    tab.udid = said.udid;
    tab.deviceId = platform === "android" ? said.name : said.udid;
    tab.deviceName = said.name;
    tab.interactive = platform === "android" ? said.interactive !== false : said.interactive === true;
    // 판이 서자마자 H264 터널로 갈아탄다 — 문이 닫혀 있으면 screencap 그대로.
    await standEmulatorVideo(tab, epoch);
  } catch (error) {
    binaryDoor?.dispose();
    failure = reportEmulatorError(
      tab,
      error,
      "emulator.connectionFailed",
    );
  }
  if (tab.emulatorEpoch !== epoch || !tabs.includes(tab)) return;
  tab.working = false;
  if (stillShowing(tab)) {
    const host = docHost(tab.pane, "emulator");
    const frame = host.querySelector(".emulator-frame");
    frame.hidden = true;
    // 갈아탄 기기는 제 첫 그림부터 다시 시작한다 — 옛 터널이 남긴 그림은
    // 이 기기의 것이 아니다.
    host.querySelector(".emulator-canvas").hidden = true;
    // 기기가 섰다고 그림이 온 것은 아니다 — 실패만 자막의 자리를 가져간다.
    if (failure === null) paintEmulatorBootCaption(tab);
    else sayInEmulatorNote(tab, failure);
    paintEmulatorView(tab);
  }
  syncEmulatorStreamVisibility();
  renderTabs();
}

async function attachEmulatorTab(tab) {
  await switchEmulatorDevice(tab, tab.platform, tab.deviceId ?? tab.udid);
}

async function shutdownEmulatorTab(tab) {
  tab.emulatorEpoch = (tab.emulatorEpoch ?? 0) + 1;
  tab.working = true;
  paintEmulatorView(tab);
  dropEmulatorBinaryDoor(tab);
  tab.video = false;
  await teardownEmulatorStream(tab.stream);
  tab.streamPaused = undefined;
  let failure = null;
  try {
    if (tab.platform === "android") {
      await invoke("shutdown_android_emulator", { serial: tab.udid });
    } else {
      await invoke("shutdown_mobile_emulator", { udid: tab.udid });
    }
  } catch (error) {
    failure = reportEmulatorError(
      tab,
      error,
      "emulator.shutdownFailed",
    );
  }
  tab.working = false;
  tab.live = false;
  // 꺼진 화면의 크기는 없다 — 다시 붙는 기기가 제 크기를 새로 잰다(1-g45).
  tab.screenSize = null;
  // 끈 판은 빈 판으로 남지 않는다: 같은 자리에 빈 셸이 선다 ("ios를 끄면
  // 화면이 비[어] … 자동으로 터미널창이 켜져야함"). 갈아끼우는 순서가 뜻이다 —
  // 셸이 먼저 자리에 앉고 에뮬레이터 탭이 나중에 빠지므로, 그 자리(분할 칸)가
  // 비는 프레임이 없다. 실패한 끄기는 그대로 남는다: 기기가 아직 살아 있고,
  // 판을 갈아치우면 그 사실도 다시 시도할 전원 단추도 함께 사라진다.
  if (failure === null && tabs.includes(tab)) {
    let term = null;
    try {
      term = await invoke("open_term_tab", { rows: 24, cols: 96, plain: true });
    } catch {
      term = null;
    }
    if (term !== null) {
      const seat = tab.pane;
      const shell = {
        id: termTabId(term),
        kind: "term",
        term,
        worktree: activeWorktreePath,
        layout: paneLeaf(term),
        activePane: term,
        ...(seat == null ? {} : { pane: seat }),
      };
      renderPanes(shell);
      openTab(shell, { focus: stillShowing(tab) });
      dropTab(tab.id);
      if (seat != null) persistStageLayouts();
      termViews.get(term)?.measure();
      resizeTermTab(term);
      return;
    }
  }
  if (stillShowing(tab)) {
    const host = docHost(tab.pane, "emulator");
    host.querySelector(".emulator-frame").hidden = true;
    host.querySelector(".emulator-canvas").hidden = true;
    sayInEmulatorNote(tab, t("emulator.off", "에뮬레이터가 꺼졌습니다"));
    paintEmulatorView(tab);
  }
}

/* 스트림별 앞 프레임의 objectURL — 해제는 다음 프레임이 앉는 순간이다. */
const emulatorFrames = new Map();

/* 그 스트림이 들고 있던 그림을 놓는다.
 *
 * objectURL은 문서가 살아 있는 한 회수되지 않으므로, 잊는 것과 놓는 것은
 * 반드시 같은 동작이어야 한다 — 네 자리가 저마다 세 줄로 그 둘을 적고 있었고,
 * 한 자리에서 `delete`만 하고 `revoke`를 빠뜨리는 것이 이 함수가 막는 일이다. */
function releaseEmulatorFrame(stream) {
  const held = emulatorFrames.get(stream);
  if (held) URL.revokeObjectURL(held);
  emulatorFrames.delete(stream);
}

/* 스트림 하나를 완전히 내린다 — 비디오 문, 백엔드 펌프, 붙잡고 있던 그림.
 *
 * 같은 세 줄이 다섯 자리에 합어져 있었고 자리마다 하나씩 빠져 있었다 — 비디오
 * 복구는 그림을 놓지 않았고, 비디오 승격은 문을 걷지 않았다. 셋 다 없는
 * 스트림에는 아무 일도 하지 않으므로 한 자리에서 셋을 다 부르는 것이 안전하다. */
async function teardownEmulatorStream(stream) {
  if (!stream) return;
  dropEmulatorVideo(stream);
  releaseEmulatorFrame(stream);
  await invoke("stop_emulator_stream", { stream }).catch(() => {});
}
const EMULATOR_BINARY_HEADER_BYTES = 8;

function makeEmulatorBinaryDoor(kind, mime = null) {
  if (typeof TauriChannel !== "function") return null;
  const channel = new TauriChannel();
  const door = { channel, stream: null, pending: null };
  const deliver = ({ sequence, bytes }) => {
    if (kind === "video") receiveEmulatorVideo(door.stream, bytes, sequence);
    else receiveEmulatorFrame(door.stream, bytes, sequence, mime);
  };
  channel.onmessage = (message) => {
    const packet = new Uint8Array(message);
    if (packet.byteLength < EMULATOR_BINARY_HEADER_BYTES) return;
    const sequence = Number(new DataView(
      packet.buffer,
      packet.byteOffset,
      EMULATOR_BINARY_HEADER_BYTES,
    ).getBigUint64(0));
    const payload = {
      sequence,
      bytes: packet.subarray(EMULATOR_BINARY_HEADER_BYTES),
    };
    if (door.stream === null) door.pending = payload;
    else deliver(payload);
  };
  door.bind = (stream) => {
    door.stream = stream;
    if (door.pending) {
      const pending = door.pending;
      door.pending = null;
      deliver(pending);
    }
  };
  door.dispose = () => {
    door.pending = null;
    door.stream = null;
    channel.onmessage = () => {};
    channel.cleanupCallback?.();
  };
  return door;
}

function dropEmulatorBinaryDoor(tab) {
  tab?.binaryDoor?.dispose?.();
  if (tab) tab.binaryDoor = null;
}

/* 숨은 탭은 화면을 소비하지 않는다. 백엔드도 같은 사실을 알아야 캡처·인코더가
 * 메모리와 CPU를 쓰지 않는다. 스트림마다 마지막 답을 기억해 stage repaint가
 * 같은 IPC를 반복하지 않게 한다. */
function syncEmulatorStreamVisibility() {
  for (const tab of tabs) {
    if (tab.kind !== "emulator" || !tab.stream) continue;
    const host = groupOf(tab.pane)?.emulatorView;
    // `host.hidden`은 그룹이 에뮬레이터를 보여주는지만 말한다. 한 그룹에
    // 에뮬레이터 탭이 둘이면 뒤에 가려진 쪽도 같은 보이는 자리를 가리키므로
    // 저 물음만으로는 영영 멈추지 않고, 캡처와 인코더가 아무도 안 보는
    // 그림을 계속 만든다.
    const paused =
      document.hidden ||
      !host ||
      host.hidden ||
      (host._emulatorTab != null && host._emulatorTab !== tab);
    if (tab.streamPaused === paused) continue;
    tab.streamPaused = paused;
    void invoke("set_emulator_stream_paused", { stream: tab.stream, paused }).catch(() => {});
  }
}

document.addEventListener("visibilitychange", syncEmulatorStreamVisibility);

function base64Bytes(bytes) {
  // Current WebView engines decode straight into the destination buffer,
  // avoiding `atob`'s full-size UTF-16-ish intermediary and the JS byte loop.
  // Older engines keep the compatible path below.
  if (typeof Uint8Array.fromBase64 === "function") return Uint8Array.fromBase64(bytes);
  const raw = atob(bytes);
  const held = new Uint8Array(raw.length);
  for (let at = 0; at < raw.length; at += 1) held[at] = raw.charCodeAt(at);
  return held;
}

/* ---- H264 비디오 문(1-g35) ----
 *
 * WebCodecs가 있으면 screencap 폴링(~1.5fps)을 내리고 기기 인코더의 스트림을
 * canvas에 그린다. 오는 것은 Annex-B라 시작 코드로 갈라 NAL로 만들고, 매개변수
 * 셋(SPS·PPS)이 모인 뒤 첫 IDR에서 디코더가 선다. 회전은 재spawn이 새 SPS로
 * 답하고 — 그때 디코더는 눕고 새 크기로 다시 선다 — 정지 화면은 스트림이
 * 조용한 것이지 죽은 게 아니다. */
const EMULATOR_NAL_SLICE = 1;
const EMULATOR_NAL_IDR = 5;
const EMULATOR_NAL_SPS = 7;
const EMULATOR_NAL_PPS = 8;
const EMULATOR_MAX_NAL_CARRY_BYTES = 2 * 1024 * 1024;
const EMULATOR_MAX_DECODE_QUEUE = 2;

/* 읽기 한 번이 NAL 경계에서 끝난다는 보장은 없다: 시작 코드(3바이트 00 00 01,
 * 또는 앞에 0이 하나 더 붙은 4바이트)로 갈라 온전한 것만 내주고, 마지막 시작
 * 코드부터는 아직 열린 NAL로 보아 코드째 남긴다 — 다음 먹이가 그 자리를 잇는다. */
function splitAnnexBNals(held) {
  const nals = [];
  let codeAt = -1;
  let from = -1;
  let at = 0;
  while (at + 2 < held.length) {
    if (held[at] !== 0 || held[at + 1] !== 0) {
      at += 1;
      continue;
    }
    const size = held[at + 2] === 1 ? 3 : held[at + 2] === 0 && held[at + 3] === 1 ? 4 : 0;
    if (size === 0) {
      at += 1;
      continue;
    }
    if (from >= 0 && at > from) nals.push(held.subarray(from, at));
    codeAt = at;
    from = at + size;
    at = from;
  }
  return { nals, rest: codeAt < 0 ? held : held.subarray(codeAt) };
}

/* WebCodecs의 avc1은 avcC 상자로 말문을 연다 — 프로필·호환·레벨은 SPS의 1..3
 * 바이트가 쥐고 있고, 디코더는 그것을 보고서야 선다. */
function avccOfParameterSets(sps, pps) {
  const held = new Uint8Array(11 + sps.length + pps.length);
  held.set([1, sps[1], sps[2], sps[3], 0xff, 0xe1, (sps.length >> 8) & 0xff, sps.length & 0xff]);
  held.set(sps, 8);
  held.set([1, (pps.length >> 8) & 0xff, pps.length & 0xff], 8 + sps.length);
  held.set(pps, 11 + sps.length);
  return held;
}

/* avcC로 선 디코더는 시작 코드가 아니라 길이 접두(4바이트 빅엔디안)를 먹는다. */
function lengthPrefixedNal(nal) {
  const held = new Uint8Array(4 + nal.length);
  held[0] = (nal.length >>> 24) & 0xff;
  held[1] = (nal.length >>> 16) & 0xff;
  held[2] = (nal.length >>> 8) & 0xff;
  held[3] = nal.length & 0xff;
  held.set(nal, 4);
  return held;
}

/* 한 스트림의 문: 바이트를 먹고 프레임을 뱉는다. `paint`는 선 프레임을 받고,
 * `fell`은 디코더가 넘어졌을 때 그 말을 받는다. */
function makeEmulatorVideoDoor(paint, fell) {
  const door = {
    paint,
    fell,
    carry: new Uint8Array(0),
    sps: null,
    pps: null,
    decoder: null,
    tick: 0,
    down: false,
  };
  door.feed = (bytes) => {
    if (door.down) return;
    if (door.carry.length + bytes.length > EMULATOR_MAX_NAL_CARRY_BYTES) {
      door.down = true;
      door.fell(t("emulator.videoOverflow", "비디오 프레임 경계가 너무 큽니다"));
      return;
    }
    const held = new Uint8Array(door.carry.length + bytes.length);
    held.set(door.carry);
    held.set(bytes, door.carry.length);
    const { nals, rest } = splitAnnexBNals(held);
    // 남은 꼬리는 제 복사본으로 — subarray는 방금 만든 판을 붙들고 있다.
    door.carry = rest.slice();
    for (const nal of nals) {
      const kind = nal[0] & 0x1f;
      if (kind === EMULATOR_NAL_SPS) {
        door.sps = nal.slice();
        // 회전 뒤의 새 SPS — 옛 디코더를 눕히고 새 크기로 다시 선다.
        door.close();
        continue;
      }
      if (kind === EMULATOR_NAL_PPS) {
        door.pps = nal.slice();
        continue;
      }
      if (kind !== EMULATOR_NAL_IDR && kind !== EMULATOR_NAL_SLICE) continue;
      // 키프레임 전의 조각은 그릴 수 없다 — 매개변수 셋과 IDR을 기다린다.
      if (!door.decoder && (!door.sps || !door.pps || kind !== EMULATOR_NAL_IDR)) continue;
      try {
        if (!door.decoder) {
          const codec =
            "avc1." +
            [...door.sps.slice(1, 4)].map((one) => one.toString(16).padStart(2, "0")).join("");
          door.decoder = new VideoDecoder({
            output: (frame) => {
              door.paint(frame);
              frame.close();
            },
            error: (error) => {
              door.down = true;
              door.fell(String(error));
            },
          });
          // 미러는 만지는 판이다 — 디코더가 프레임을 몇 장 쥐고 있다가
          // 내보내면 그만큼 손이 늦는다. `optimizeForLatency`는 오는 대로
          // 내보내라는 말(실측: 이것 없이는 첫 장만 나오고 나머지는 버퍼에
          // 머문다).
          door.decoder.configure({
            codec,
            description: avccOfParameterSets(door.sps, door.pps),
            optimizeForLatency: true,
          });
        }
        // WebCodecs가 그리기보다 입력을 늦게 먹으면 오래된 delta를 버린다.
        // 키프레임은 복구점이라 절대 버리지 않는다.
        if (
          kind !== EMULATOR_NAL_IDR &&
          door.decoder.decodeQueueSize > EMULATOR_MAX_DECODE_QUEUE
        ) continue;
        door.decoder.decode(
          new EncodedVideoChunk({
            type: kind === EMULATOR_NAL_IDR ? "key" : "delta",
            timestamp: door.tick * 1000,
            data: lengthPrefixedNal(nal),
          }),
        );
        door.tick += 1;
      } catch (error) {
        // 넘어진 문은 다시 세우지 않는다 — 다음 attach가 새 문을 연다.
        door.down = true;
        door.fell(String(error));
        return;
      }
    }
  };
  door.close = () => {
    if (!door.decoder) return;
    try {
      door.decoder.close();
    } catch {
      // 이미 누운 디코더 — 닫는 일에 두 번은 없다.
    }
    door.decoder = null;
  };
  door.dispose = () => {
    door.down = true;
    door.close();
    door.carry = new Uint8Array(0);
    door.sps = null;
    door.pps = null;
  };
  return door;
}

/* 스트림별로 열려 있는 비디오 문. */
const emulatorVideoDoors = new Map();

/* screencap에서 H264로 갈아탄다: 창이 WebCodecs를 가졌고 판이 Android일 때만
 * 두 번째 문을 두드린다. 문이 열리면 옛 스트림을 내리고 canvas가 <img>를
 * 대신하며, 열리지 않으면 아무 일도 없었던 듯 screencap이 그대로 흐른다. */
async function recoverEmulatorVideo(tab, failedStream, error) {
  if (!tabs.includes(tab) || tab.stream !== failedStream || tab.platform !== "android") return;
  await teardownEmulatorStream(failedStream);
  dropEmulatorBinaryDoor(tab);
  const epoch = tab.emulatorEpoch ?? 0;
  const binaryDoor = makeEmulatorBinaryDoor("frame", "image/png");
  try {
    const said = await invoke("start_android_stream", {
      avd: tab.deviceId,
      ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
    });
    if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch) {
      binaryDoor?.dispose();
      if (said?.stream) void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
      return;
    }
    tab.stream = said.stream;
    binaryDoor?.bind(said.stream);
    tab.binaryDoor = binaryDoor;
    tab.video = false;
    tab.streamPaused = undefined;
    tab.interactive = said.interactive !== false;
    tab.live = false;
    const host = groupOf(tab.pane)?.emulatorView;
    if (host) {
      host.querySelector(".emulator-canvas").hidden = true;
      sayInEmulatorNote(tab, t("emulator.videoFallback", "비디오 연결을 복구하는 중…"));
      paintEmulatorView(tab);
    }
    syncEmulatorStreamVisibility();
  } catch (fallbackError) {
    binaryDoor?.dispose();
    sayInEmulatorNote(
      tab,
      reportEmulatorError(tab, `${error} · ${fallbackError}`, "emulator.connectionFailed"),
    );
  }
}

async function standEmulatorVideo(tab, epoch = tab.emulatorEpoch ?? 0) {
  if (tab.platform !== "android" || typeof VideoDecoder === "undefined") return;
  let said;
  const binaryDoor = makeEmulatorBinaryDoor("video");
  try {
    said = await invoke("start_emulator_video", {
      serial: tab.udid,
      ...(binaryDoor ? { onVideo: binaryDoor.channel } : {}),
    });
  } catch {
    binaryDoor?.dispose();
    // 폴백: 이 기계엔 터널이 없다 — 폴링이 계속 그린다.
    return;
  }
  // 대답이 비어도 같은 폴백이다 — 문 없는 백엔드가 null로 답할 수 있다.
  if (!said?.stream) {
    binaryDoor?.dispose();
    return;
  }
  if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch) {
    binaryDoor?.dispose();
    void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
    return;
  }
  const shed = tab.stream;
  const shedBinary = tab.binaryDoor;
  const videoStream = said.stream;
  binaryDoor?.bind(videoStream);
  const door = makeEmulatorVideoDoor(
    (frame) => {
      const host = groupOf(tab.pane)?.emulatorView;
      const screen = host?.querySelector(".emulator-canvas");
      if (!screen) return;
      if (screen.width !== frame.displayWidth || screen.height !== frame.displayHeight) {
        screen.width = frame.displayWidth;
        screen.height = frame.displayHeight;
        // 크기는 첫 프레임과 회전(재spawn의 새 SPS)만 바꾼다 — 그때만
        // 판을 다시 잰다(1-g45).
        tab.screenSize = { width: frame.displayWidth, height: frame.displayHeight };
        layoutEmulatorScreen(host, tab);
      }
      screen.getContext("2d")?.drawImage(frame, 0, 0);
      if (screen.hidden) {
        screen.hidden = false;
        host.querySelector(".emulator-frame").hidden = true;
      }
      const note = host.querySelector(".emulator-note");
      if (note) note.hidden = true;
      if (!tab.live) {
        tab.live = true;
        paintEmulatorView(tab);
      }
    },
    (error) => {
      void recoverEmulatorVideo(tab, videoStream, error);
    },
  );
  emulatorVideoDoors.set(videoStream, door);
  tab.video = true;
  tab.stream = videoStream;
  tab.binaryDoor = binaryDoor;
  tab.streamPaused = undefined;
  await teardownEmulatorStream(shed);
  shedBinary?.dispose?.();
  syncEmulatorStreamVisibility();
}

/* 터널을 걷는다 — 스트림이 죽는 자리마다(탭 닫기·기기 갈아타기·전원 끄기). */
function dropEmulatorVideo(stream) {
  const door = emulatorVideoDoors.get(stream);
  if (!door) return;
  door.dispose();
  emulatorVideoDoors.delete(stream);
}

function receiveEmulatorVideo(stream, bytes, sequence) {
  const door = emulatorVideoDoors.get(stream);
  try {
    if (door) door.feed(bytes);
  } finally {
    if (Number.isSafeInteger(sequence)) {
      void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
    }
  }
}

listen("emulator:video", (event) => {
  const { stream, bytes, sequence } = event.payload;
  receiveEmulatorVideo(stream, base64Bytes(bytes), sequence);
});

/* 슬롯은 바이트가 도착한 그 자리에서 돌려준다 — 그림이 화면에 앉기를
 * 기다리지 않는다.
 *
 * ack가 `frame.onload`에 매달려 있으면 그것은 역압(backpressure) 신호가
 * 아니라 지연(latency) 신호다. 펌프는 고리의 맨 위에서 슬롯부터
 * 기다리고(ios.rs:533 `wait_for_payload_slot`), 그 다음에야 시계를 켜
 * `FRAME_CEILING`을 잰다 — 그러니 ack가 늦은 만큼은 16ms 안에 흡수되는
 * 것이 아니라 16ms 위에 그대로 얹힌다. 그리고 그 ack는 그림이 다
 * 읽힐 때까지 기다린 뒤에야 두 번째 IPC 왕복(macOS에서 invoke는 ipc
 * 커스텀 프로토콜로 가는 fetch다)을 통째로 더 태운다.
 *
 * 창이 하나보다 넓어지는 순간 onload는 신뢰할 수 없는 자리이기도 하다:
 * 같은 <img>에 src를 두 번 연달아 얹으면 WebKit은 앞 장의 로드를
 * 중단하고 마지막 것에만 load를 발화한다. `onerror`도 같은 이유로
 * 사라진다 — 그것이 하던 일은 ack를 흘리지 않는 것뿐이었고, 이제 ack는
 * 그림보다 먼저 떠난다. 바이트가 깨진 그림은 안 앉아도 ack되고, 펌프는
 * 멈추는 대신 계속 간다 — onerror가 바로 그것을 주선하고 있었다. */
function receiveEmulatorFrame(stream, bytes, sequence, mime = "image/jpeg") {
  if (Number.isSafeInteger(sequence)) {
    void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
  }
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab) return;
  const host = groupOf(tab.pane)?.emulatorView;
  const frame = host?.querySelector(".emulator-frame");
  if (!frame) return;
  // 이 자리는 그룹의 것이고, 같은 그룹의 에뮬레이터 탭들이 그것 하나를 나눠
  // 쓴다(22731과 같은 사실). 가려진 탭의 프레임을 여기에 앉히면 앞에 있는
  // 탭의 화면이 남의 기기로 바뀌고, 아래의 `frame.hidden = false`와 쪽지
  // 감추기가 그 탭이 아직 기다리고 있는 말을 대신 지운다. 임자가 없는
  // 자리는 아무도 보고 있지 않으므로 그대로 받는다 — 첫 그림이 첫
  // paintEmulatorView보다 빨리 와도 잃지 않기 위해서다.
  if (host._emulatorTab && host._emulatorTab !== tab) return;
  const was = emulatorFrames.get(stream);
  let url;
  try {
    url = URL.createObjectURL(new Blob([bytes], { type: mime }));
  } catch {
    return;
  }
  emulatorFrames.set(stream, url);
  // onload 속성이라 프레임마다 갈아끼워도 리스너가 쌓이지 않는다 — 크기가
  // 같은 다음 그림은 그냥 앉고, 첫 그림과 회전만 판을 다시 잰다(1-g45).
  //
  // 이제 이 자리가 지는 것은 치수뿐이다. 다음 장이 앞 장의 로드를 끊으면 이
  // 되불림은 그 한 장에 대해 건너뛰어지고, 실제로 앉는 다음 그림이 같은
  // 조건을 다시 재므로 스스로 낫는다 — 다만 첫 치수가 반드시 첫 장에서
  // 온다는 보장은 이제 없다.
  frame.onload = () => {
    if (
      frame.naturalWidth > 0 &&
      (tab.screenSize?.width !== frame.naturalWidth ||
        tab.screenSize?.height !== frame.naturalHeight)
    ) {
      tab.screenSize = { width: frame.naturalWidth, height: frame.naturalHeight };
      layoutEmulatorScreen(host, tab);
    }
  };
  frame.src = url;
  frame.hidden = false;
  const note = host.querySelector(".emulator-note");
  if (note) note.hidden = true;
  if (was) URL.revokeObjectURL(was);
  if (!tab.live) {
    tab.live = true;
    paintEmulatorView(tab);
    tab.engaged = undefined;
    reportEmulatorAttention(host, emulatorAttentionOf(host));
  }
}

listen("emulator:frame", (event) => {
  const { stream, bytes, sequence, mime = "image/jpeg" } = event.payload;
  try {
    receiveEmulatorFrame(stream, base64Bytes(bytes), sequence, mime);
  } catch {
    if (Number.isSafeInteger(sequence)) {
      void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
    }
  }
});

/* 입력 문이 열렸다는 소식. 스트림을 여는 대답에 실려 오지 않는 이유는 그것을
 * 알아내는 값이 헬퍼의 콜드 스타트이고, 첫 그림은 그 값을 기다릴 이유가 없기
 * 때문이다 — 판은 그동안 그리고 있고, 만질 수 있게 되는 순간 이 말이 온다. */
listen("emulator:capability", (event) => {
  const { stream, interactive } = event.payload;
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab || tab.interactive === interactive) return;
  tab.interactive = interactive;
  paintEmulatorView(tab);
});

listen("emulator:note", (event) => {
  const { stream, code, note } = event.payload;
  const message = emulatorNoteMessage(code, note);
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab) return;
  /* 기기가 꺼진 것은 스트림의 병이 아니다. 펌프는 그 자리에서 기다리다가
   * 기기가 돌아오면 같은 판에 새 스트림을 잇는다 — 여기서 비디오 복구로
   * 넘어가면 멀쩡한 스트림을 헐고 느린 녹화 길로 내려앉는다. 판은 말만
   * 바꾸고, 첫 그림이 오는 순간 `live`가 스스로 되살아난다. */
  if (code === EMULATOR_DEVICE_OFFLINE) {
    sayInEmulatorNote(tab, message);
    if (tab.live) {
      tab.live = false;
      paintEmulatorView(tab);
    }
    return;
  }
  if (tab.video) {
    void recoverEmulatorVideo(tab, stream, message);
    return;
  }
  sayInEmulatorNote(tab, message);
  if (tab.live) {
    tab.live = false;
    paintEmulatorView(tab);
  }
});

/* 팔레트의 에뮬레이터 문(1-g28): 스트림을 열고 그 거울을 탭으로 세운다 —
 * Orca처럼 창 '안'이다 (라이브 보고 2026-08-15 "orca는 창안에뜸"). */
let mobileEmulatorList = [];

/* 두 플랫폼을 한 목록으로: 선택기가 iOS 시뮬레이터와 Android AVD를 함께
 * 든다. value는 `<platform>:<id>` — id는 udid(iOS)이거나 AVD 이름(Android). */
async function refreshEmulatorFleet() {
  const [ios, android] = await Promise.all([
    invoke("mobile_emulators", {}).catch(() => []),
    invoke("android_emulators", {}).catch(() => []),
  ]);
  mobileEmulatorList = [
    ...(Array.isArray(ios) ? ios : []).map((device) => ({
      platform: "ios",
      id: device.udid,
      name: device.name,
    })),
    ...(Array.isArray(android) ? android : []).map((device) => ({
      platform: "android",
      id: device.avd,
      name: device.avd,
    })),
  ];
  return mobileEmulatorList;
}

/* 이 창이 주는 에뮬레이터 탭 이름. 스트림이 아니라 창이 이름을 주는 이유는
 * 스트림이 기기를 갈아탈 때마다 바뀌기 때문이다 — 스트림을 찾는 자리는 전부
 * `tab.stream`을 보므로 이름에서 스트림을 읽어 가는 손은 없다. */
let emulatorTabSeq = 0;

/* 새 에뮬레이터 탭: 판을 먼저 세우고, 붙는 일은 기기 갈아타기와 같은 문으로
 * 보낸다.
 *
 * 판을 먼저 세우는 이유는 원본이 그 이유를 자기 주석에 적어 두었다 —
 * `open-mobile-emulator-tab.ts:88`의 동기 마운트가 `:100`의 attach await보다
 * 앞이고, 주석은 "the pane is visible but inert while serve-sim settles"라고
 * 말한다. 기다린 뒤에 세우면 그 사이 사람은 빈 무대를 본다(실측 609ms).
 *
 * 붙는 절차 — 이진 문 만들기·스트림 시작·이미 붙어 있던 스트림을 그 탭에
 * 넘겨주기·이름표 갈아입기·H264 터널로 갈아타기 — 는 `switchEmulatorDevice`가
 * 이미 전부 들고 있다. 여기서 다시 쓰지 않는다. */
async function openEmulatorTab(platform = "ios", device, { from = null, agent = false } = {}) {
  const caller = from === null ? null : tabOfTerm(from);
  const away = caller !== null && caller.worktree !== activeWorktreePath;
  if (agent && caller === null) {
    toast(t(
      "emulator.agentOpenUnseated",
      "에이전트가 에뮬레이터를 열었지만 요청한 터미널을 알 수 없어, 현재 그룹에 비활성 탭으로 추가했습니다.",
    ));
  }
  const focus = !agent && !away;
  const stood = !focus ? null : caller !== null ? standBeside(caller.pane) : standBesideFocused();
  if (stood !== null) optimizeRichStageGroup(stood);
  emulatorTabSeq += 1;
  const id = `emulator:${emulatorTabSeq}`;
  openTab({
    id,
    kind: "emulator",
    platform,
    deviceId: device ?? null,
    interactive: false,
    working: true,
    live: false,
    emulatorEpoch: 0,
    ...(caller === null ? {} : { worktree: caller.worktree, pane: caller.pane }),
    ...(stood === null ? {} : { pane: stood }),
    // 누구의 거울인가(t-6336): 그 판의 일이 끝나 기기가 반납되면 이 탭이 걷힌다.
    ...(caller === null ? {} : { borrower: from }),
  }, { focus });
  if (stood !== null) persistStageLayouts();
  const tab = tabs.find((one) => one.id === id);
  if (!tab) return;
  // 기기 목록은 첫 그림과 인과가 없다 — 고르는 상자를 채우려는 것뿐이므로
  // 붙는 길을 막지 않고 따로 채운다.
  void refreshEmulatorFleet()
    .then(() => {
      if (tabs.includes(tab) && stillShowing(tab)) paintEmulatorView(tab);
    })
    .catch(() => {});
  await switchEmulatorDevice(tab, platform, device, {
    focus,
    borrower: caller === null ? null : from,
  });
}

/* A Computer Use agent opens the exact same in-window surface as the palette.
 * Revalidate the event at the frontend boundary: emitted payloads are data,
 * never instructions or a model-specific device shortcut. The backend fleet
 * lookup decides which installed device is available when `device` is absent.
 * `term` is the pane whose door asked (t-6379): the mirror is seated in that
 * pane's checkout, and only a whole number names one. */
listen("emulator:agent-open", (event) => {
  if (isPopout) return;
  const payload = event?.payload ?? {};
  const platform = payload.platform;
  if (platform !== "ios" && platform !== "android") return;
  const candidate = typeof payload.device === "string" ? payload.device : "";
  const device = candidate.trim() && candidate.length <= 512 ? candidate : undefined;
  const from = Number.isInteger(payload.term) && payload.term >= 0 ? payload.term : null;
  void openEmulatorTab(platform, device, { from, agent: true });
});

/* A device an agent borrowed was returned (t-6336): its borrower's work
 * ended, and the backend has already stopped its streams and put it down.
 * The mirrors that agent opened of it go with it — a mirror of a device that
 * is off stood for three hours on 09-23 (14:49–18:00). A mirror the person
 * opened is theirs and stays. */
listen("emulator:loan-returned", (event) => {
  if (isPopout) return;
  const { platform, device } = event?.payload ?? {};
  if (typeof device !== "string" || device === "") return;
  for (const tab of tabs.filter((one) => one.kind === "emulator"
    && one.borrower != null
    && one.platform === platform
    && (one.deviceId === device || one.udid === device))) {
    closeTab(tab.id);
  }
});

/* 「빌린 기기 n · 마지막 사용」 — how many devices agents' panes borrowed and
 * when one was last used (t-6336). Standing only while something is lent,
 * and read again once a minute while it stands, because a borrowed device's
 * last use moves with every door verb and nothing announces that. */
const EMULATOR_LOANS_TICK_MS = 60_000;
let emulatorLoans = { count: 0, lastUsedMs: null };

/* The loan book's one sentence, for the status bar's chip and for the task
 * board's machine strip (t-6588) — one state, one sentence, two places it
 * stands. Empty while nothing is lent. */
function emulatorLoansWords(now) {
  const { count, lastUsedMs } = emulatorLoans;
  if (count === 0) return "";
  return lastUsedMs === null || now - lastUsedMs < 60_000
    ? t("emulator.loansNow", "빌린 기기 {{count}} · 방금 사용", { count })
    : t("emulator.loans", "빌린 기기 {{count}} · 마지막 사용 {{ago}} 전", {
        count,
        ago: agoWord(lastUsedMs, now),
      });
}

function paintEmulatorLoans(summary) {
  const count = Number.isSafeInteger(summary?.count) && summary.count > 0 ? summary.count : 0;
  const lastUsedMs = Number.isFinite(summary?.lastUsedMs) ? summary.lastUsedMs : null;
  emulatorLoans = { count, lastUsedMs };
  const chip = el("sb-loans");
  chip.hidden = count === 0;
  if (count > 0) say(el("sb-loans-words"), () => emulatorLoansWords(Date.now()));
  emulatorLoansTick.sync();
}

function refreshEmulatorLoans() {
  void invoke("emulator_loans").then(paintEmulatorLoans).catch(() => {});
}

const emulatorLoansTick = idlePoller({
  wanted: () => emulatorLoans.count > 0,
  every: EMULATOR_LOANS_TICK_MS,
  tick: refreshEmulatorLoans,
  onResume: refreshEmulatorLoans,
});

listen("emulator:loans", (event) => {
  if (isPopout) return;
  paintEmulatorLoans(event?.payload);
});
if (!isPopout) refreshEmulatorLoans();

/* `zerocode-ssh open` — the shell is already connected when this arrives.
 *
 * The backend dials, because that is what lets `open` answer the agent with a
 * pane id at once; the only thing left is the seat, which is this window's to
 * give. So this mounts a shell that EXISTS rather than starting one, and a
 * payload naming a term this window never made simply finds no screen —
 * `mountTermTab` builds the view, and the backend is the only thing that can
 * feed it. Same revalidation as the emulator door: emitted payloads are data,
 * never instructions.
 *
 * Seated where it was asked for (t-66346), by the emulator door's rule:
 * `from` is the terminal whose door asked, read off the pane key the door
 * presented — never a word of the command — and the tab goes into that
 * terminal's checkout and group. Asked from another checkout, it stands there
 * and the person's screen stays as it was (10-20 15:58: an SSH tab another
 * project's agent opened stood on the stage the person was reading, and took
 * it); asked from the checkout in front, it stands beside the pane that asked
 * and takes the keyboard, as before; asked from a terminal this window cannot
 * name, it is added to the current group without taking anything, and a line
 * says why. Then the window says where it seated it, for the agent's answer
 * (`seatedIn`). */
listen("ssh:agent-open", (event) => {
  if (isPopout) return;
  const payload = event?.payload ?? {};
  const term = payload.term;
  if (!Number.isInteger(term) || term < 0) return;
  const label = typeof payload.label === "string" && payload.label.trim()
    ? payload.label.slice(0, 200)
    : undefined;
  const remoteHost = typeof payload.remoteHost === "string" && payload.remoteHost.trim()
    ? payload.remoteHost.slice(0, 512)
    : undefined;
  const from = Number.isInteger(payload.from) && payload.from >= 0 ? payload.from : null;
  const caller = from === null ? null : tabOfTerm(from);
  if (caller === null) {
    toast(t(
      "ssh.agentOpenUnseated",
      "에이전트가 터미널을 열었지만 요청한 터미널을 알 수 없어, 현재 그룹에 비활성 탭으로 추가했습니다.",
    ));
  }
  const focus = caller !== null && caller.worktree === activeWorktreePath;
  mountTermTab(term, {
    ...(label === undefined ? {} : { label }),
    ...(remoteHost === undefined ? {} : { remoteHost }),
    ...(caller === null ? {} : { worktree: caller.worktree, pane: caller.pane }),
  }, { placement: "tab", focus });
  const seated = tabOfTerm(term);
  void invoke("ssh_agent_seated", {
    term,
    worktree: seated?.worktree ?? null,
    group: seated?.pane ?? null,
  }).catch(() => {});
});

/* ---- 스크린샷 마크업 (B02 ②) --------------------------------------------
 *
 * Orca의 마크업 편집기, 실측 그대로(unsaved-close-queue-Cm9a2nZJ.js): 색 일곱,
 * 굵기 셋, 글자 다섯 단, 도구 여섯(펜·형광펜·화살표·사각형·타원·텍스트),
 * 확정 레이어 + 진행 셰이프의 두 겹 캔버스, past/future의 undo 문서. 페이지
 * 사각형은 네이티브 판의 것이므로 편집기는 판을 눕히고 그 자리에 선다 —
 * 캡처(browser_snapshot)가 먼저, 그 다음 판이 눕는다. */
const MARKUP_COLORS = ["#ef4444", "#f97316", "#eab308", "#22c55e", "#3b82f6", "#111827", "#ffffff"];
const MARKUP_WIDTHS = [2, 4, 8];
const MARKUP_FONT_SIZES = [14, 18, 24, 32, 48];
const MARKUP_DOWNSCALE_STEPS = [1, 0.85, 0.7, 0.55, 0.4, 0.3];
const MARKUP_HIGHLIGHT_ALPHA = 0.35;
const MARKUP_ARROW_HEAD_ANGLE = 0.45;
const MARKUP_TEXT_FONT =
  'ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif';
/* 클립보드 한도(clipboard-image-ddN0rPTV.js): base64 24MiB자 → 원본 18MiB,
 * 그리고 32Mi 픽셀. */
const MARKUP_MAX_SOURCE_BYTES = Math.floor(((24 * 1024 * 1024) / 4) * 3);
const MARKUP_MAX_PIXELS = 32 * 1024 * 1024;

function markupNormalizeRect(from, to) {
  return {
    x: Math.min(from.x, to.x),
    y: Math.min(from.y, to.y),
    width: Math.abs(to.x - from.x),
    height: Math.abs(to.y - from.y),
  };
}

function markupHaloColor(color) {
  return color.toLowerCase() === "#ffffff" ? "rgba(0,0,0,0.65)" : "rgba(255,255,255,0.85)";
}

function markupStrokePolyline(ctx, points, width) {
  if (points.length === 0) return;
  if (points.length === 1) {
    const point = points[0];
    ctx.beginPath();
    ctx.arc(point.x, point.y, Math.max(width / 2, 1), 0, Math.PI * 2);
    ctx.fill();
    return;
  }
  ctx.beginPath();
  ctx.moveTo(points[0].x, points[0].y);
  for (let i = 1; i < points.length; i += 1) ctx.lineTo(points[i].x, points[i].y);
  ctx.stroke();
}

function markupArrowHead(from, to, width) {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  if (dx === 0 && dy === 0) return null;
  const angle = Math.atan2(dy, dx);
  const size = Math.max(10, width * 3.5);
  const leftAngle = angle + Math.PI - MARKUP_ARROW_HEAD_ANGLE;
  const rightAngle = angle + Math.PI + MARKUP_ARROW_HEAD_ANGLE;
  return {
    left: { x: to.x + size * Math.cos(leftAngle), y: to.y + size * Math.sin(leftAngle) },
    right: { x: to.x + size * Math.cos(rightAngle), y: to.y + size * Math.sin(rightAngle) },
  };
}

function markupDrawShape(ctx, shape) {
  ctx.save();
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.strokeStyle = shape.color;
  ctx.fillStyle = shape.color;
  if (shape.kind === "pen") {
    ctx.lineWidth = shape.width;
    markupStrokePolyline(ctx, shape.points, shape.width);
  } else if (shape.kind === "highlight") {
    ctx.globalAlpha = MARKUP_HIGHLIGHT_ALPHA;
    const width = shape.width * 4;
    ctx.lineWidth = width;
    markupStrokePolyline(ctx, shape.points, width);
  } else if (shape.kind === "arrow") {
    ctx.lineWidth = shape.width;
    ctx.beginPath();
    ctx.moveTo(shape.from.x, shape.from.y);
    ctx.lineTo(shape.to.x, shape.to.y);
    ctx.stroke();
    const head = markupArrowHead(shape.from, shape.to, shape.width);
    if (head) {
      ctx.beginPath();
      ctx.moveTo(head.left.x, head.left.y);
      ctx.lineTo(shape.to.x, shape.to.y);
      ctx.lineTo(head.right.x, head.right.y);
      ctx.stroke();
    }
  } else if (shape.kind === "rect") {
    ctx.lineWidth = shape.width;
    const rect = markupNormalizeRect(shape.from, shape.to);
    ctx.strokeRect(rect.x, rect.y, rect.width, rect.height);
  } else if (shape.kind === "ellipse") {
    ctx.lineWidth = shape.width;
    const rect = markupNormalizeRect(shape.from, shape.to);
    ctx.beginPath();
    ctx.ellipse(
      rect.x + rect.width / 2,
      rect.y + rect.height / 2,
      rect.width / 2,
      rect.height / 2,
      0,
      0,
      Math.PI * 2,
    );
    ctx.stroke();
  } else if (shape.kind === "text") {
    ctx.font = `600 ${shape.fontSize}px ${MARKUP_TEXT_FONT}`;
    ctx.textBaseline = "top";
    ctx.lineWidth = Math.max(shape.fontSize / 6, 2);
    ctx.strokeStyle = markupHaloColor(shape.color);
    ctx.strokeText(shape.text, shape.at.x, shape.at.y);
    ctx.fillText(shape.text, shape.at.x, shape.at.y);
  }
  ctx.restore();
}

function markupScaleShape(shape, scale) {
  const point = (one) => ({ x: one.x * scale, y: one.y * scale });
  if (shape.kind === "pen" || shape.kind === "highlight") {
    return { ...shape, width: shape.width * scale, points: shape.points.map(point) };
  }
  if (shape.kind === "text") {
    return { ...shape, fontSize: shape.fontSize * scale, at: point(shape.at) };
  }
  return { ...shape, width: shape.width * scale, from: point(shape.from), to: point(shape.to) };
}

/* Orca의 undo 문서: 셰이프 배열의 스냅숏이 past로, redo가 future로. */
function markupCommit(held, shape) {
  held.past.push(held.shapes.slice());
  held.future.length = 0;
  held.shapes.push(shape);
}

function markupSetShapes(held, shapes) {
  held.past.push(held.shapes.slice());
  held.future.length = 0;
  held.shapes = shapes;
}

function markupUndo(held) {
  const prev = held.past.pop();
  if (prev === undefined) return;
  held.future.unshift(held.shapes);
  held.shapes = prev;
}

function markupRedo(held) {
  const next = held.future.shift();
  if (next === undefined) return;
  held.past.push(held.shapes);
  held.shapes = next;
}

/* 캡처 → 편집기. 실패는 토스트로 말하고 아무것도 남기지 않는다(실측 문장). */
async function startBrowserMarkup(tab) {
  if (tab.marking || !browserWorkspaceCanControl(tab) || (tab.agentWorkspace && tab.workspace?.snapshotSupported !== true)) return;
  const revision = tab.workspace?.revision;
  const host = groupOf(tab.pane)?.browserView;
  const body = host?.querySelector(".browser-body");
  const rect = body?.getBoundingClientRect();
  if (!rect || rect.width <= 0 || rect.height <= 0) {
    toast(t("browser.markup.unavailable", "이 페이지에서는 스크린샷 마크업을 사용할 수 없습니다"), "halt");
    return;
  }
  let base;
  try {
    base = await invoke("browser_snapshot", { label: tab.label });
  } catch {
    toast(t("browser.markup.captureFailed", "그릴 페이지를 캡처하지 못했습니다"), "halt");
    return;
  }
  if (!browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab) || tab.workspace?.revision !== revision) return;
  tab.marking = {
    base,
    cssWidth: rect.width,
    cssHeight: rect.height,
    outputScale: window.devicePixelRatio || 1,
    shapes: [],
    past: [],
    future: [],
    inProgress: null,
    tool: "pen",
    color: MARKUP_COLORS[0],
    width: 4,
    fontSize: 18,
    pendingText: null,
    busy: false,
    node: null,
  };
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
}

function closeBrowserMarkup(tab) {
  if (!tab.marking) return;
  tab.marking = null;
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
}

/* 확정 레이어에 shapes를, 화면 캔버스에 확정+진행을 — 실측 renderCommittedLayer
 * / blitMarkupScene의 결. DPR은 [1,4]로 클램프(clampMarkupScale). */
function markupRepaint(held) {
  const canvas = held.node?.querySelector(".browser-markup-canvas");
  if (!canvas) return;
  const scale = Math.min(Math.max(window.devicePixelRatio || 1, 1), 4);
  const width = Math.max(1, Math.round(held.cssWidth * scale));
  const height = Math.max(1, Math.round(held.cssHeight * scale));
  if (held.layer.width !== width || held.layer.height !== height) {
    held.layer.width = width;
    held.layer.height = height;
    held.layerDirty = true;
  }
  if (held.layerDirty) {
    const layerCtx = held.layer.getContext("2d");
    layerCtx.setTransform(scale, 0, 0, scale, 0, 0);
    layerCtx.clearRect(0, 0, held.cssWidth, held.cssHeight);
    for (const shape of held.shapes) markupDrawShape(layerCtx, shape);
    held.layerDirty = false;
  }
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  const ctx = canvas.getContext("2d");
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, width, height);
  if (held.layer.width > 0) ctx.drawImage(held.layer, 0, 0, width, height);
  ctx.setTransform(scale, 0, 0, scale, 0, 0);
  if (held.inProgress) markupDrawShape(ctx, held.inProgress);
  const undo = held.node.querySelector(".browser-markup-undo");
  const redo = held.node.querySelector(".browser-markup-redo");
  const wipe = held.node.querySelector(".browser-markup-clear");
  undo.disabled = held.past.length === 0;
  redo.disabled = held.future.length === 0;
  wipe.disabled = held.past.length === 0 && held.future.length === 0;
  const dot = held.node.querySelector(".browser-markup-dot");
  dot.style.backgroundColor = held.color;
  const sizeSaid = held.node.querySelector(".browser-markup-fontsize-said");
  sizeSaid.textContent = String(held.fontSize);
  for (const one of held.node.querySelectorAll(".browser-markup-tool")) {
    one.setAttribute("aria-pressed", one.dataset.tool === held.tool ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-swatch")) {
    one.setAttribute("aria-pressed", one.dataset.color === held.color ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-width")) {
    one.setAttribute("aria-pressed", Number(one.dataset.width) === held.width ? "true" : "false");
  }
  for (const one of held.node.querySelectorAll(".browser-markup-size")) {
    one.setAttribute(
      "aria-pressed",
      Number(one.dataset.size) === held.fontSize ? "true" : "false",
    );
  }
}

/* 진행 중 텍스트: 캔버스 위 그 자리의 input — Enter가 확정, Escape가 물린다
 * (실측). 빈(공백뿐인) 글은 셰이프가 되지 않는다. */
function markupCommitPendingText(tab, value) {
  const held = tab.marking;
  if (!held?.pendingText) return;
  const at = { x: held.pendingText.x, y: held.pendingText.y };
  held.pendingText = null;
  held.node.querySelector(".browser-markup-text")?.remove();
  const trimmed = value.trim();
  if (trimmed.length > 0) {
    markupCommit(held, {
      kind: "text",
      color: held.color,
      at,
      text: trimmed,
      fontSize: held.fontSize,
    });
    held.layerDirty = true;
  }
  markupRepaint(held);
}

function markupPlacePendingText(tab, point) {
  const held = tab.marking;
  if (held.pendingText) return;
  held.pendingText = { x: point.x, y: point.y };
  const field = document.createElement("input");
  field.className = "browser-markup-text";
  field.type = "text";
  field.spellcheck = false;
  field.setAttribute("aria-label", t("browser.markup.textInput", "주석 텍스트"));
  field.style.left = `${point.x}px`;
  field.style.top = `${point.y}px`;
  field.style.fontSize = `${held.fontSize}px`;
  field.style.color = held.color;
  field.style.textShadow =
    held.color.toLowerCase() === "#ffffff"
      ? "0 0 3px rgba(0,0,0,0.7)"
      : "0 0 3px rgba(255,255,255,0.9), 0 0 2px rgba(255,255,255,0.9)";
  field.addEventListener("pointerdown", (event) => event.stopPropagation());
  field.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      markupCommitPendingText(tab, field.value);
    } else if (event.key === "Escape") {
      event.preventDefault();
      held.pendingText = null;
      field.remove();
    }
  });
  field.addEventListener("blur", () => {
    if (tab.marking?.pendingText) markupCommitPendingText(tab, field.value);
  });
  held.node.querySelector(".browser-markup-stage").appendChild(field);
  requestAnimationFrame(() => field.focus());
}

function buildMarkupEditor(tab) {
  const held = tab.marking;
  const root = document.createElement("div");
  root.className = "browser-markup-editor";
  held.node = root;
  held.layer = document.createElement("canvas");
  held.layerDirty = true;

  const stage = document.createElement("div");
  stage.className = "browser-markup-stage";
  const image = document.createElement("img");
  image.className = "browser-markup-img";
  image.alt = "";
  image.draggable = false;
  image.src = held.base;
  const canvas = document.createElement("canvas");
  canvas.className = "browser-markup-canvas";
  stage.append(image, canvas);
  root.appendChild(stage);

  const pointAt = (event) => {
    const box = canvas.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  };
  canvas.addEventListener("pointerdown", (event) => {
    if (held.busy || event.button !== 0) return;
    const point = pointAt(event);
    if (held.tool === "text") {
      event.preventDefault();
      markupPlacePendingText(tab, point);
      return;
    }
    canvas.setPointerCapture(event.pointerId);
    held.inProgress =
      held.tool === "pen" || held.tool === "highlight"
        ? { kind: held.tool, color: held.color, width: held.width, points: [point] }
        : { kind: held.tool, color: held.color, width: held.width, from: point, to: point };
    markupRepaint(held);
  });
  canvas.addEventListener("pointermove", (event) => {
    const going = held.inProgress;
    if (!going) return;
    const point = pointAt(event);
    if (going.kind === "pen" || going.kind === "highlight") going.points.push(point);
    else going.to = point;
    markupRepaint(held);
  });
  const settle = () => {
    if (!held.inProgress) return;
    markupCommit(held, held.inProgress);
    held.inProgress = null;
    held.layerDirty = true;
    markupRepaint(held);
  };
  canvas.addEventListener("pointerup", settle);
  canvas.addEventListener("pointercancel", settle);

  // ---- 아래 가운데의 두 줄: 도구 막대, 그리고 확인 줄(실측 배치) ----
  const dock = document.createElement("div");
  dock.className = "browser-markup-dock";
  const bar = document.createElement("div");
  bar.className = "browser-markup-bar";
  const tools = [
    ["pen", "pencil", t("browser.markup.pen", "펜")],
    ["highlight", "highlighter", t("browser.markup.highlight", "형광펜")],
    ["arrow", "arrow-up-right", t("browser.markup.arrow", "화살표")],
    ["rect", "square", t("browser.markup.rect", "사각형")],
    ["ellipse", "circle", t("browser.markup.ellipse", "타원")],
    ["text", "type", t("browser.markup.text", "텍스트")],
  ];
  for (const [kind, glyph, label] of tools) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-tool";
    one.dataset.tool = kind;
    one.dataset.tip = label;
    one.setAttribute("aria-label", label);
    one.innerHTML = icon(glyph);
    one.addEventListener("click", () => {
      held.tool = kind;
      markupRepaint(held);
    });
    bar.appendChild(one);
  }
  const sep = () => {
    const line = document.createElement("span");
    line.className = "browser-markup-sep";
    return line;
  };
  bar.appendChild(sep());
  // 색·두께 팝오버(실측: 스와치 일곱 + 두께 셋)와 글자 크기 팝오버(다섯 단).
  const styleWrap = document.createElement("span");
  styleWrap.className = "browser-markup-pop-wrap";
  const styleDoor = document.createElement("button");
  styleDoor.type = "button";
  styleDoor.className = "browser-markup-tool browser-markup-style";
  styleDoor.dataset.tip = t("browser.markup.style", "색상 및 두께");
  styleDoor.setAttribute("aria-label", t("browser.markup.style", "색상 및 두께"));
  styleDoor.innerHTML = '<span class="browser-markup-dot"></span>';
  const stylePop = document.createElement("div");
  stylePop.className = "browser-markup-pop";
  stylePop.hidden = true;
  const swatches = document.createElement("div");
  swatches.className = "browser-markup-swatches";
  for (const color of MARKUP_COLORS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-swatch";
    one.dataset.color = color;
    one.setAttribute("aria-label", color);
    one.style.backgroundColor = color;
    one.addEventListener("click", () => {
      held.color = color;
      markupRepaint(held);
    });
    swatches.appendChild(one);
  }
  const widths = document.createElement("div");
  widths.className = "browser-markup-widths";
  for (const width of MARKUP_WIDTHS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-width";
    one.dataset.width = String(width);
    one.setAttribute("aria-label", t("browser.markup.widthOption", "{{n}} px", { n: width }));
    one.innerHTML = `<span style="width:${width + 2}px;height:${width + 2}px"></span>`;
    one.addEventListener("click", () => {
      held.width = width;
      markupRepaint(held);
    });
    widths.appendChild(one);
  }
  stylePop.append(swatches, widths);
  styleDoor.addEventListener("click", () => {
    stylePop.hidden = !stylePop.hidden;
    sizePop.hidden = true;
  });
  styleWrap.append(styleDoor, stylePop);
  bar.appendChild(styleWrap);
  const sizeWrap = document.createElement("span");
  sizeWrap.className = "browser-markup-pop-wrap";
  const sizeDoor = document.createElement("button");
  sizeDoor.type = "button";
  sizeDoor.className = "browser-markup-tool browser-markup-fontsize";
  sizeDoor.dataset.tip = t("browser.markup.fontSize", "글자 크기");
  sizeDoor.setAttribute("aria-label", t("browser.markup.fontSize", "글자 크기"));
  sizeDoor.innerHTML = `${icon("type")}<span class="browser-markup-fontsize-said"></span>`;
  const sizePop = document.createElement("div");
  sizePop.className = "browser-markup-pop";
  sizePop.hidden = true;
  const sizes = document.createElement("div");
  sizes.className = "browser-markup-sizes";
  for (const size of MARKUP_FONT_SIZES) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "browser-markup-size";
    one.dataset.size = String(size);
    one.setAttribute("aria-label", t("browser.markup.widthOption", "{{n}} px", { n: size }));
    one.textContent = String(size);
    one.addEventListener("click", () => {
      held.fontSize = size;
      markupRepaint(held);
    });
    sizes.appendChild(one);
  }
  sizePop.appendChild(sizes);
  sizeDoor.addEventListener("click", () => {
    sizePop.hidden = !sizePop.hidden;
    stylePop.hidden = true;
  });
  sizeWrap.append(sizeDoor, sizePop);
  bar.appendChild(sizeWrap);
  bar.appendChild(sep());
  const undo = document.createElement("button");
  undo.type = "button";
  undo.className = "browser-markup-tool browser-markup-undo";
  undo.dataset.tip = t("browser.markup.undo", "실행 취소");
  undo.setAttribute("aria-label", t("browser.markup.undo", "실행 취소"));
  undo.innerHTML = icon("undo-2");
  undo.addEventListener("click", () => {
    markupUndo(held);
    held.layerDirty = true;
    markupRepaint(held);
  });
  const redo = document.createElement("button");
  redo.type = "button";
  redo.className = "browser-markup-tool browser-markup-redo";
  redo.dataset.tip = t("browser.markup.redo", "다시 실행");
  redo.setAttribute("aria-label", t("browser.markup.redo", "다시 실행"));
  redo.innerHTML = icon("redo-2");
  redo.addEventListener("click", () => {
    markupRedo(held);
    held.layerDirty = true;
    markupRepaint(held);
  });
  const wipe = document.createElement("button");
  wipe.type = "button";
  wipe.className = "browser-markup-tool browser-markup-clear";
  wipe.dataset.tip = t("browser.markup.clear", "모두 지우기");
  wipe.setAttribute("aria-label", t("browser.markup.clear", "모두 지우기"));
  wipe.innerHTML = icon("trash");
  wipe.addEventListener("click", () => {
    held.pendingText = null;
    held.node.querySelector(".browser-markup-text")?.remove();
    held.inProgress = null;
    if (held.shapes.length > 0) markupSetShapes(held, []);
    held.layerDirty = true;
    markupRepaint(held);
  });
  bar.append(undo, redo, wipe);
  dock.appendChild(bar);

  const confirm = document.createElement("div");
  confirm.className = "browser-markup-confirm";
  const hint = document.createElement("span");
  hint.className = "browser-markup-hint";
  hint.textContent = t(
    "browser.markup.hint",
    "페이지에 그린 다음 마크업을 복사해 에이전트에 붙여넣으세요.",
  );
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "browser-markup-act";
  cancel.innerHTML = `${icon("x")}<span>${t("browser.markup.cancel", "취소")}</span>`;
  cancel.addEventListener("click", () => closeBrowserMarkup(tab));
  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "browser-markup-act browser-markup-copy";
  copy.innerHTML = `${icon("check")}<span>${t("browser.markup.copy", "마크업 복사")}</span>`;
  copy.addEventListener("click", () => void copyBrowserMarkup(tab));
  confirm.append(hint, cancel, copy);
  dock.appendChild(confirm);
  root.appendChild(dock);

  markupRepaint(held);
  return root;
}

/* 합성과 배달(실측 composeMarkupDataUrl): 바탕을 cssW×scale로 눕히고 셰이프를
 * 같은 자로 얹은 뒤, 한도(원본 18MiB·32Mi픽셀)에 들 때까지 사다리를 내려간다.
 * 클립보드에는 픽셀(RGBA)로 — PNG 인코딩은 한도 셈에만 쓴다. */
function markupDataUrlBytes(dataUrl) {
  const comma = dataUrl.indexOf(",");
  if (comma === -1) return 0;
  const payload = dataUrl.slice(comma + 1);
  const padding = payload.endsWith("==") ? 2 : payload.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((payload.length * 3) / 4) - padding);
}

/* 한도 셈에 쓰는 PNG 크기 — blob이 제 크기를 이미 아니 data URL을 왕복할
 * 이유가 없다(Orca는 dataUrl 길이로 셌다 — 값은 같고 길은 짧다). */
function markupPngBytes(canvas) {
  return new Promise((resolve) => {
    if (typeof canvas.toBlob === "function") {
      canvas.toBlob((blob) => {
        if (blob) resolve(blob.size);
        else resolve(markupDataUrlBytes(canvas.toDataURL("image/png")));
      }, "image/png");
      return;
    }
    resolve(markupDataUrlBytes(canvas.toDataURL("image/png")));
  });
}

function markupBase64(bytes) {
  let out = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    out += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
  }
  return btoa(out);
}

async function copyBrowserMarkup(tab) {
  const held = tab.marking;
  if (!held || held.busy) return;
  const image = held.node?.querySelector(".browser-markup-img");
  if (!image || !image.complete) return;
  held.busy = true;
  held.node.querySelector(".browser-markup-copy").disabled = true;
  try {
    const area = held.cssWidth * held.cssHeight;
    const wanted = Math.min(Math.max(held.outputScale, 1), 4);
    const scale = area > 0 ? Math.min(wanted, Math.sqrt(MARKUP_MAX_PIXELS / area)) : wanted;
    const composite = document.createElement("canvas");
    composite.width = Math.max(1, Math.floor(held.cssWidth * scale));
    composite.height = Math.max(1, Math.floor(held.cssHeight * scale));
    const ctx = composite.getContext("2d");
    ctx.drawImage(image, 0, 0, composite.width, composite.height);
    for (const shape of held.shapes) markupDrawShape(ctx, markupScaleShape(shape, scale));
    let chosen = null;
    for (const step of MARKUP_DOWNSCALE_STEPS) {
      let canvas = composite;
      if (step < 1) {
        canvas = document.createElement("canvas");
        canvas.width = Math.max(1, Math.round(composite.width * step));
        canvas.height = Math.max(1, Math.round(composite.height * step));
        canvas.getContext("2d").drawImage(composite, 0, 0, canvas.width, canvas.height);
      }
      const bytes = await markupPngBytes(canvas);
      chosen = canvas;
      if (bytes <= MARKUP_MAX_SOURCE_BYTES) break;
    }
    const pixels = chosen
      .getContext("2d")
      .getImageData(0, 0, chosen.width, chosen.height);
    await invoke("set_clipboard_image", {
      rgba: markupBase64(new Uint8Array(pixels.data.buffer)),
      width: chosen.width,
      height: chosen.height,
    });
    toast(
      t("browser.markup.copied", "마크업을 복사했습니다 — 에이전트에 붙여넣으세요 ({{keys}})", {
        keys: chordLabel("mod+v"),
      }),
    );
    closeBrowserMarkup(tab);
  } catch (error) {
    toast(t("browser.markup.attachFailed", "마크업 스크린샷을 첨부하지 못했습니다"), "halt");
    held.busy = false;
    const door = held.node?.querySelector(".browser-markup-copy");
    if (door) door.disabled = false;
  }
}

/* One download's line: the mark for its state, the filename with the state
 * word and the origin, then the hands — 열기/표시 only once it is a file,
 * and 닫기 always (Orca's row; no cancel — the hook gives no handle). */
function browserDownloadRow(tab, row) {
  const line = document.createElement("div");
  line.className = "browser-dl";
  line.dataset.state = row.state;
  const glyph =
    row.state === "finished" ? "circle-check" : row.state === "failed" ? "octagon-x" : "download";
  line.innerHTML = icon(glyph);
  const words = document.createElement("span");
  words.className = "browser-dl-words";
  let origin = "";
  try {
    origin = new URL(row.url).host;
  } catch {
    /* a URL the page invented — the filename still names the row */
  }
  const state =
    row.state === "finished"
      ? t("browser.dl.done", "다운로드 완료")
      : row.state === "failed"
        ? t("browser.dl.failed", "다운로드 실패")
        : t("browser.dl.going", "다운로드 중");
  words.textContent = origin ? `${row.file} — ${state} · ${origin}` : `${row.file} — ${state}`;
  line.appendChild(words);
  const acts = document.createElement("div");
  acts.className = "browser-dl-acts";
  if (row.state === "finished") {
    const open = document.createElement("button");
    open.type = "button";
    open.className = "browser-dl-act";
    open.textContent = t("browser.dl.open", "열기");
    open.addEventListener("click", () => {
      invoke("open_download", { path: row.path }).catch(showError);
    });
    const show = document.createElement("button");
    show.type = "button";
    show.className = "browser-dl-act";
    show.textContent = t("browser.dl.show", "표시");
    show.addEventListener("click", () => {
      invoke("show_download", { path: row.path }).catch(showError);
    });
    acts.append(open, show);
  }
  const dismiss = document.createElement("button");
  dismiss.type = "button";
  dismiss.className = "browser-dl-act";
  dismiss.textContent = t("browser.dl.dismiss", "닫기");
  dismiss.addEventListener("click", () => {
    const rows = browserDownloads.get(tab.label) ?? [];
    browserDownloads.set(tab.label, rows.filter((one) => one !== row));
    if (stillShowing(tab)) paintBrowserView(tab);
  });
  acts.appendChild(dismiss);
  line.appendChild(acts);
  return line;
}

function paintBrowserView(tab) {
  const host = docHost(tab.pane, "browser");
  wireBrowserHost(host);
  host._browserTab = tab;
  paintBrowserCloseNote(host, tab);
  paintBrowserFailure(host, tab);
  // 머리띠의 「주석」은 도구줄의 연필과 같은 모드 스위치다(t-11959).
  paintArtifactStrip(host.querySelector(".artifact-strip"), tab, (version) => {
    submitBrowserAddress(tab, pathAsFileUrl(version.path));
  }, {
    annotate: () => toggleBrowserGrab(host, "annotate"),
    armed: browserGrab !== null && browserGrab.label === tab.label && browserGrab.mode === "annotate",
  });
  paintArtifactHint(host.querySelector(".artifact-hint"), tab);
  // 문서 보기(t-59665 ⑥): 아티팩트를 제 파일 위에서 보는 동안 주소줄이 접히고 머리가 한 줄이 된다.
  // 링크로 다른 곳에 가면 — 머리띠는 서 있어도 — 주소줄이 다시 선다. 규칙은 한 선택자가 쥔다.
  const reading = tab.artifact !== null && tab.artifact !== undefined && artifactTabOnItsFile(tab);
  if (host.classList.contains("is-artifact-reading") !== reading) {
    host.classList.toggle("is-artifact-reading", reading);
    // 한 줄인지 두 줄인지는 판의 폭이 정한다 — 재는 것은 다음 프레임에, 그리기가 배치를 강제하지 않게.
    requestAnimationFrame(() => syncArtifactReadingRow(host));
  }
  // 다른 탭의 덮개 그림은 이 탭의 것이 아니다(t-59665 ④).
  const shade = artifactShadeOf(host);
  if (shade && !shade.hidden && shade._label !== tab.label) liftArtifactShade(host);
  const reload = host.querySelector(".browser-reload");
  // The face is markup, so it is only rebuilt when it CHANGES — a paint per
  // frame rewriting identical SVG would cost layout for nothing.
  const face = tab.loading ? "loader" : "refresh";
  if (reload.dataset.face !== face) {
    reload.dataset.face = face;
    reload.innerHTML = icon(face);
    const said = tab.loading ? t("browser.stop", "중지") : t("browser.reload", "새로고침");
    reload.dataset.tip = said;
    reload.setAttribute("aria-label", said);
  }
  reload.classList.toggle("is-loading", tab.loading === true);
  const address = host.querySelector(".browser-address");
  // Never over somebody's typing: the bar being edited belongs to the person
  // until they leave it (Orca's address bar holds its own draft the same way).
  if (document.activeElement !== address) {
    address.value = tab.url === BROWSER_BLANK_URL ? "" : (tab.url ?? "");
  }
  // A blank page has nothing to grab; Orca greys its crosshair the same way.
  const grab = host.querySelector(".browser-grab");
  const blank = !tab.url || tab.url === BROWSER_BLANK_URL;
  grab.disabled = blank;
  grab.classList.toggle(
    "is-armed",
    browserGrab !== null && browserGrab.label === tab.label && browserGrab.mode === "copy",
  );
  const annotate = host.querySelector(".browser-annotate");
  annotate.disabled = blank;
  annotate.classList.toggle(
    "is-armed",
    browserGrab !== null && browserGrab.label === tab.label && browserGrab.mode === "annotate",
  );
  const held = browserAnnotations.get(tab.label) ?? [];
  const badge = annotate.querySelector(".browser-badge");
  badge.hidden = held.length === 0;
  badge.textContent = String(held.length);
  const notes = host.querySelector(".browser-notes");
  notes.hidden = held.length === 0;
  notes.querySelector(".browser-notes-count").textContent = t(
    "browser.annotate.count",
    "주석 {{n}}개",
    { n: held.length },
  );
  // 무장한 판의 배너: 모드가 제 문장을 말하고, 방금의 C 복사는 잠깐 제
  // 확인을 말한다 (1-g18).
  const grabbar = host.querySelector(".browser-grabbar");
  const armedHere = browserGrab !== null && browserGrab.label === tab.label;
  grabbar.hidden = !armedHere;
  if (armedHere) {
    const words = grabbar.querySelector(".browser-grabbar-words");
    if (Date.now() < browserGrabCopiedUntil) {
      words.textContent = t("browser.grab.copied", "복사되었습니다");
    } else if (browserGrab.mode === "annotate") {
      words.textContent = t(
        "browser.grab.bannerAnnotate",
        "선택한 요소에 대한 피드백을 추가합니다 — Esc 취소",
      );
    } else {
      words.textContent = t(
        "browser.grab.bannerCopy",
        "요소를 클릭해 에이전트로 보내거나, 가리킨 채 C를 눌러 복사합니다 — Esc 취소",
      );
    }
  }
  paintBrowserBookmarks(host.querySelector(".browser-bookmarks"), tab);
  // 찾기 스트립: tab.finding이 세우고 눕힌다 — grab 배너와 같은 형제라
  // 서면 판이 스스로 내려앉는다.
  const dlbar = host.querySelector(".browser-dlbar");
  const downloadsHeld = browserDownloads.get(tab.label) ?? [];
  const dlKey = `${tab.label}:${downloadsHeld.map((row) => `${row.state}|${row.file}|${row.path}|${row.url}`).join(";")}`;
  if (dlbar.dataset.key !== dlKey) {
    dlbar.dataset.key = dlKey;
    dlbar.replaceChildren();
    dlbar.hidden = downloadsHeld.length === 0;
    for (const row of downloadsHeld) dlbar.appendChild(browserDownloadRow(tab, row));
  }
  paintBrowserFillBar(host.querySelector(".browser-fillbar"), tab);
  // 마크업(B02 ②): 편집기가 판의 자리(.browser-body)에 선다 — 판은
  // syncBrowserPanes가 marking을 보고 눕힌다. 캔버스 상태는 세션 소유라
  // 노드는 한 번 지어 지니고 다닌다.
  const bodyBox = host.querySelector(".browser-body");
  if (tab.marking) {
    const editor = tab.marking.node ?? buildMarkupEditor(tab);
    if (editor.parentNode !== bodyBox) bodyBox.appendChild(editor);
  } else {
    bodyBox.querySelector(".browser-markup-editor")?.remove();
  }
  const findbar = host.querySelector(".browser-findbar");
  findbar.hidden = tab.finding !== true;
  const findCount = host.querySelector(".browser-find-count");
  if (!tab.findCount) {
    findCount.textContent = "";
  } else if (tab.findCount.count === 0) {
    findCount.textContent = t("browser.find.none", "일치 없음");
  } else {
    findCount.textContent = `${tab.findCount.index} / ${tab.findCount.count}`;
  }
  // 줄이 서고 눕는 것은 판의 사각형이 변하는 일 — 곧장 다시 잰다.
  paintBrowserWorkspace(host, tab);
  // 작업 탭이 손을 넘기면 도구줄의 단추가 서고 눕는다 — 한 줄에 드는 폭이 달라진다.
  syncBrowserToolbarRows(host);
  syncBrowserPanes();
}

/* ⌘F는 앞에 선 브라우저 판에서 찾기를 연다 — 네이티브 판이 키를 쥔 동안엔
 * 창이 못 듣지만, 주소창·툴바에 초점이 있을 때와 재열림 직후엔 여기로 온다.
 * 판이 쥔 상태의 확실한 문은 툴바의 찾기 버튼이다. */
document.addEventListener("keydown", (event) => {
  if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "f") return;
  if (tasksInFront()) {
    const source = document.querySelector(".task-tab.is-active")?.dataset.source;
    const field = source === "github"
      ? el("task-gh-search")
      : source === "jira"
        ? el("jira-search")
        : null;
    if (field) {
      event.preventDefault();
      field.focus();
    }
    return;
  }
  const tab = currentTab();
  if (tab?.kind !== "browser" || browserCovered()) return;
  const host = groupOf(tab.pane)?.browserView;
  if (!host || host.hidden) return;
  event.preventDefault();
  if (!tab.finding) toggleBrowserFind(host, tab);
  else host.querySelector(".browser-find-input").focus();
});

/* 타이핑이 멎고 스스로 찾기까지의 사이, 그리고 질의로 쳐주는 크기의 끝 —
 * Orca의 살아있는 찾기(1-g34)가 재는 두 값. */
const BROWSER_FIND_DEBOUNCE_MS = 200;
const BROWSER_FIND_QUERY_MAX_BYTES = 2 * 1024;

/* ---- design mode: grab an element, send it to an agent (1-g5) ----
 *
 * Orca's "Grab page element" reaches its guest through an Electron preload
 * (`extractHoverPayload`, `formatGrabPayloadAsText`) and its result rides the
 * agent-send popover (`openAgentSendPopoverTargetMode`, source
 * "browser-annotations"). Our guest has NO IPC back — the same app-origin
 * isolation that keeps a visited site out of this window keeps the page from
 * pushing us a pick. So the backend arms a crosshair in the page
 * (`browser_grab_arm`), the page leaves what it captured on a global, and this
 * side POLLS for it (`browser_grab_take`) — the one road an eval-only channel
 * allows. What comes back is put into words and handed to the same send
 * picker the review notes use. */
const BROWSER_GRAB_POLL_MS = 250;
/* Refresh once just after the copy-confirmation deadline so the grab banner
 * cannot keep stale success text. */
const GRAB_REFRESH_MS = 1600;

/* One grab in flight at a time: the crosshair lives in the guest page, and a
 * second arm would stack overlays there. `label` is the pane being grabbed,
 * `timer` the poll that watches for a pick, `button` the anchor the send
 * picker opens beside. */
let browserGrab = null;

/* 판마다 모인 주석 — Orca의 `browserAnnotations`. 라벨이 키, 전송·탭 닫기가
 * 비운다. */
const browserAnnotations = new Map();

/* C 복사의 확인이 배너에 사는 마감 — 지나면 배너가 제 문장으로 돌아간다.
 * 상태로 두는 이유: 배너는 paint가 그리고, paint는 아무 때나 다시 온다. */
let browserGrabCopiedUntil = 0;

/* Orca의 뷰포트 프리셋(BROWSER_VIEWPORT_PRESETS, unsaved-close-queue:3448) —
 * 실측값 그대로. deviceScaleFactor와 모바일 UA는 Electron 에뮬레이션의
 * 몫이라 wry에는 문이 없다: 여기서는 **크기**가 전부고, 그래서 라벨도
 * 크기만 말한다 (1-g19). */
const BROWSER_VIEWPORT_PRESETS = [
  { id: "mobile-s", label: "Mobile S — 320 × 568", width: 320, height: 568 },
  { id: "mobile-m", label: "Mobile M — 375 × 667", width: 375, height: 667 },
  { id: "mobile-l", label: "Mobile L — 425 × 812", width: 425, height: 812 },
  { id: "tablet", label: "Tablet — 768 × 1024", width: 768, height: 1024 },
  { id: "laptop", label: "Laptop — 1024 × 768", width: 1024, height: 768 },
  { id: "laptop-l", label: "Laptop L — 1440 × 900", width: 1440, height: 900 },
  { id: "desktop", label: "Desktop — 1920 × 1080", width: 1920, height: 1080 },
];

/* 판을 프리셋 상자 안으로 — 가로는 중앙, 세로는 위에 붙인다(devtools의
 * 자세). 몸보다 큰 프리셋은 몸에 맞춰 줄어든다: 창보다 큰 판은 거짓말이다. */
/* An agent's `viewport <label> WxH` is a box no preset names: the tab keeps
 * it as the word itself ("500x400"), and it is placed like a preset. */
function customViewportOf(word) {
  const found = /^(\d{3,4})x(\d{3,4})$/.exec(typeof word === "string" ? word : "");
  return found ? { id: word, width: Number(found[1]), height: Number(found[2]) } : null;
}

function viewportBox(rect, presetId) {
  const preset = BROWSER_VIEWPORT_PRESETS.find((one) => one.id === presetId)
    ?? customViewportOf(presetId);
  if (!preset) return rect;
  const width = Math.min(preset.width, rect.width);
  const height = Math.min(preset.height, rect.height);
  return {
    x: rect.x + (rect.width - width) / 2,
    y: rect.y,
    width,
    height,
  };
}

function refreshGrabButtons() {
  for (const view of document.querySelectorAll(".browser-view")) {
    const tab = view._browserTab;
    if (tab) paintBrowserView(tab);
  }
}

function stopBrowserGrab(disarm) {
  if (browserGrab === null) return;
  const { label, timer } = browserGrab;
  clearTimeout(timer);
  browserGrab = null;
  // Only tell the pane to drop its crosshair when WE are standing it down; a
  // pick or a cancel already tore the overlay down on the page's side.
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (disarm && browserWorkspaceCanControl(tab)) invoke("browser_grab_disarm", browserWorkspaceArgs(tab)).catch(() => {});
  refreshGrabButtons();
}

async function pollBrowserGrab(label) {
  if (browserGrab === null || browserGrab.label !== label) return;
  let poll;
  try {
    poll = await invoke("browser_grab_take", { label });
  } catch {
    // The pane went away — closed, or navigated out from under us. Give up
    // quietly rather than poll a hole forever.
    stopBrowserGrab(false);
    return;
  }
  // The world may have moved while the eval was in flight (toggled off, or the
  // crosshair jumped to another pane).
  if (browserGrab === null || browserGrab.label !== label) return;
  if (poll.cancelled) {
    stopBrowserGrab(false);
    return;
  }
  if (poll.picked) {
    if (browserGrab.mode === "annotate") {
      // 주석은 모인다: 카드가 보탠 한 건을 쌓고, Orca처럼 크로스헤어를 다시
      // 세워 다음 요소를 기다린다. 보내는 손은 뱃지에 있다.
      const held = browserAnnotations.get(label) ?? [];
      held.push(poll.picked);
      browserAnnotations.set(label, held);
      refreshGrabButtons();
      armBrowserGrab(label, "annotate");
      return;
    }
    if (poll.picked.via === "key-c") {
      // C는 클립보드로 — 클릭 없이, 피커 없이 (Orca 배너 #46). 크로스헤어는
      // 다시 서서 다음 복사를 기다리고, 배너가 잠깐 확인을 말한다.
      void clipboardText.write(formatGrabText(poll.picked));
      browserGrabCopiedUntil = Date.now() + 1500;
      refreshGrabButtons();
      setTimeout(refreshGrabButtons, GRAB_REFRESH_MS);
      armBrowserGrab(label, "copy");
      return;
    }
    const button = browserGrab.button;
    stopBrowserGrab(false);
    void deliverGrab(button, poll.picked);
    return;
  }
  browserGrab.timer = setTimeout(() => pollBrowserGrab(label), BROWSER_GRAB_POLL_MS);
}

/* Orca's pane menu (1-g13), in this window's own menu vocabulary. The rows
 * and their order are Orca's (`BrowserPane`, unsaved-close-queue:8767): the
 * link trio when the pointer was over a link, the selection's copy when
 * there was one, then the three navigations, then the two page rows —
 * separated exactly where Orca separates them. */
function browserMenuItems(tab, said) {
  if (!browserWorkspaceCanControl(tab)) return [];
  const revision = tab.workspace?.revision;
  const items = [];
  const linkUrl = typeof said.linkUrl === "string" ? said.linkUrl : "";
  if (linkUrl) {
    items.push(
      {
        label: t("browser.menu.openHere", "이 브라우저에서 링크 열기"),
        run: () => openBrowserTab(linkUrl, { beside: true }),
      },
      {
        label: t("browser.menu.openOut", "기본 브라우저에서 링크 열기"),
        run: () => {
          const out = externalBrowserUrl(linkUrl);
          if (out) openExternal(out);
        },
      },
      {
        label: t("browser.menu.copyLink", "링크 주소 복사"),
        run: () => void clipboardText.write(linkUrl),
      },
      { separator: true },
    );
  }
  const selection = typeof said.selectionText === "string" ? said.selectionText.trim() : "";
  if (selection) {
    items.push(
      {
        label: t("browser.menu.copy", "복사"),
        run: () => void clipboardText.write(selection),
      },
      { separator: true },
    );
  }
  items.push(
    {
      label: t("browser.back", "뒤로"),
      run: () => invoke("browser_history", browserWorkspaceArgs(tab, { delta: -1 })),
    },
    {
      label: t("browser.forward", "앞으로"),
      run: () => invoke("browser_history", browserWorkspaceArgs(tab, { delta: 1 })),
    },
    {
      label: t("browser.reload", "새로고침"),
      run: () => invoke("browser_reload", browserWorkspaceArgs(tab)),
    },
    { separator: true },
    {
      label: t("browser.menu.openPageOut", "기본 브라우저에서 페이지 열기"),
      run: () => {
        const out = externalBrowserUrl(tab.url);
        if (out) openExternal(out);
      },
    },
    {
      label: t("browser.menu.copyPage", "페이지 주소 복사"),
      run: () => void clipboardText.write(tab.url ?? ""),
    },
  );
  return items.map((item) => item.run ? {
    ...item,
    run: () => browserWorkspaceCanControl(tab) && tab.workspace?.revision === revision && item.run(),
  } : item);
}

/* The window asks the page whether it was right-clicked, and only while a
 * pane is actually in front: a native pane's clicks never reach this DOM, so
 * asking is the only way to hear one, and asking a hidden pane would be a
 * heartbeat nobody is listening to. */
const BROWSER_MENU_POLL_MS = 300;
const browserMenuPoll = idlePoller({
  wanted: () => currentTab()?.kind === "browser" && browserWorkspaceCanControl(currentTab()),
  every: BROWSER_MENU_POLL_MS,
  tick: takeBrowserMenu,
});

function watchBrowserMenu() {
  browserMenuPoll.sync();
}

function takeBrowserMenu() {
  const tab = currentTab();
  if (tab?.kind !== "browser" || !browserWorkspaceCanControl(tab) || browserCovered() || !sidebarMenu.hidden) return;
  invoke("browser_menu_take", { label: tab.label })
    .then((said) => {
      if (!said || !browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab)) return;
      // The page's coordinates are the BODY's; the menu lives in the
      // window, so the pane's own corner is the offset.
      const view = [...document.querySelectorAll(".browser-view")].find(
        (one) => one._browserTab === tab,
      );
      const body = view?.querySelector(".browser-body");
      const box = body?.getBoundingClientRect();
      openSidebarMenu(
        (box?.left ?? 0) + (said.x ?? 0),
        (box?.top ?? 0) + (said.y ?? 0),
        browserMenuItems(tab, said),
      );
    })
    .catch(() => {});
}

/* 페이지 내 찾기(1-g32·1-g34). tab.finding이 스트립의 생사를 쥐고, 명령은 판에
 * window.find를 주입한다(백엔드가 질의를 JSON 문자열로 이스케이프). 질의는
 * 살아 있다(1-g34) — 타이핑이 멎고 200ms 뒤 스스로 감기고, 비면 기다리지 않고
 * 그 자리에서 걷힌다. */
function toggleBrowserFind(host, tab) {
  if (!browserWorkspaceCanControl(tab)) return;
  if (tab.finding) {
    closeBrowserFind(host, tab);
    return;
  }
  tab.finding = true;
  if (stillShowing(tab)) paintBrowserView(tab);
  const input = host.querySelector(".browser-find-input");
  input.value = tab.findQuery ?? "";
  input.focus();
  input.select();
  // 다시 열리면 기억한 질의를 그 자리에서 다시 감는다 — Orca의 재열림.
  const query = findableBrowserQuery(input.value);
  if (query && query !== tab.findLast) void runBrowserFind(tab, query, true);
}

/* 질의의 공용 경계(1-g34·1-g38): 비었거나 maxBytes(UTF-8)를 넘으면 질의가
 * 아니다. 바이트로 재는 이유는 UTF-16 단위가 사람이 친 글자의 크기가 아니어서고,
 * 이 창에서 질의를 받는 상자가 둘이 된 뒤로 그 자를 두 벌 두지 않는다. */
function boundedQuery(raw, maxBytes) {
  const query = raw ?? "";
  if (!query) return "";
  return new TextEncoder().encode(query).length > maxBytes ? "" : query;
}

/* 질의의 경계: 빈 것과 2KB(UTF-8 바이트)를 넘는 것은 질의가 아니다.
 * 그 밖에는 공백까지 그대로 — Orca는 질의를 다듬지 않는다. */
function findableBrowserQuery(raw) {
  return boundedQuery(raw, BROWSER_FIND_QUERY_MAX_BYTES);
}

/* 타이핑의 문: 타이핑이 멎고 200ms 뒤 스스로 찾는다. 이미 감긴 질의면
 * 잠자코, 비거나 과대한 질의는 기다리지 않고 즉시 걷는다. */
function scheduleBrowserFind(tab, raw) {
  if (!browserWorkspaceCanControl(tab)) return;
  if (tab.findTimer) {
    clearTimeout(tab.findTimer);
    tab.findTimer = null;
  }
  tab.findQuery = raw ?? "";
  const query = findableBrowserQuery(raw);
  if (!query) {
    dropBrowserFindMarks(tab);
    return;
  }
  if (query === tab.findLast) return;
  tab.findTimer = setTimeout(() => {
    tab.findTimer = null;
    void runBrowserFind(tab, query, true);
  }, BROWSER_FIND_DEBOUNCE_MS);
}

/* Enter·버튼의 문: 미룬 타이핑 찾기를 접고 그 자리에서 찾는다 — 같은
 * 질의면 다음·이전으로 돌고, 새 질의면 처음부터 감는다. */
function pressBrowserFind(tab, raw, forward) {
  if (tab.findTimer) {
    clearTimeout(tab.findTimer);
    tab.findTimer = null;
  }
  void runBrowserFind(tab, raw, forward);
}

async function runBrowserFind(tab, query, forward) {
  if (!browserWorkspaceCanControl(tab)) return;
  const revision = tab.workspace?.revision;
  const needle = findableBrowserQuery(query);
  tab.findQuery = query ?? "";
  if (!needle) {
    dropBrowserFindMarks(tab);
    return;
  }
  try {
    const hit = await invoke("browser_find", browserWorkspaceArgs(tab, {
      query: needle,
      forward,
      matchCase: false,
    }));
    if (!browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab) || tab.workspace?.revision !== revision) return;
    tab.findLast = needle;
    tab.findCount = hit ? { count: hit.count ?? 0, index: hit.index ?? 0 } : { count: 0, index: 0 };
  } catch (error) {
    showError(String(error));
    return;
  }
  if (stillShowing(tab)) paintBrowserView(tab);
}

/* 걷기: 하이라이트·개수·마지막 질의를 함께 지운다 — 걷을 것이 있을 때만
 * 판을 부른다. */
function dropBrowserFindMarks(tab) {
  const hadMarks = tab.findLast != null || tab.findCount != null;
  tab.findLast = null;
  tab.findCount = null;
  if (hadMarks && browserWorkspaceCanControl(tab)) void invoke("browser_find_clear", browserWorkspaceArgs(tab)).catch(() => {});
  if (stillShowing(tab)) paintBrowserView(tab);
}

function closeBrowserFind(host, tab) {
  if (!tab.finding) return;
  tab.finding = false;
  if (tab.findTimer) {
    clearTimeout(tab.findTimer);
    tab.findTimer = null;
  }
  tab.findLast = null;
  tab.findCount = null;
  if (browserWorkspaceCanControl(tab)) void invoke("browser_find_clear", browserWorkspaceArgs(tab)).catch(() => {});
  if (stillShowing(tab)) paintBrowserView(tab);
  keySink.focus();
}

function toggleBrowserGrab(host, mode = "copy") {
  const tab = host._browserTab;
  if (!browserWorkspaceCanControl(tab)) return;
  // A second click on the armed pane's SAME mode stands the crosshair down;
  // the other mode takes the crosshair over.
  if (browserGrab !== null && browserGrab.label === tab.label && browserGrab.mode === mode) {
    stopBrowserGrab(true);
    return;
  }
  if (browserGrab !== null) stopBrowserGrab(true);
  // 주석을 다는 사람은 이 페이지를 두고 본다 — 미리보기 탭이었으면 남는 탭이 된다(t-55370).
  if (mode === "annotate") keepTab(tab);
  const button = host.querySelector(mode === "annotate" ? ".browser-annotate" : ".browser-grab");
  browserGrab = { label: tab.label, mode, timer: 0, button };
  refreshGrabButtons();
  armBrowserGrab(tab.label, mode);
}

/* Arm (and re-arm after each added annotation — Orca's `grab.rearm()`). */
function armBrowserGrab(label, mode) {
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (!browserWorkspaceCanControl(tab)) return;
  invoke("browser_grab_arm", browserWorkspaceArgs(tab, { mode }))
    .then(() => {
      if (browserGrab !== null && browserGrab.label === label) {
        browserGrab.timer = setTimeout(() => pollBrowserGrab(label), BROWSER_GRAB_POLL_MS);
      }
    })
    .catch((error) => {
      stopBrowserGrab(false);
      showError(String(error));
    });
}

/* One grabbed element, put into words for an agent. The field set and order
 * are Orca's `formatGrabPayloadAsText` — the interface the agent has learned
 * to read — in this window's own text. Untrusted page strings, so the whole
 * thing is data the agent quotes, never markup this window renders. */
function formatGrabText(picked) {
  const lines = [];
  lines.push(t("browser.grab.header", "브라우저에서 잡은 요소 — {{url}}", { url: picked.url ?? "" }));
  lines.push("");
  lines.push(`${t("browser.grab.tag", "태그")}: ${picked.tag ?? ""}`);
  if (picked.name) lines.push(`${t("browser.grab.name", "이름")}: "${picked.name}"`);
  if (picked.role) lines.push(`${t("browser.grab.role", "역할")}: ${picked.role}`);
  if (picked.selector) lines.push(`${t("browser.grab.selector", "선택자")}: ${picked.selector}`);
  const rect = picked.rect;
  if (rect && (rect.w || rect.h)) {
    lines.push(`${t("browser.grab.size", "크기")}: ${Math.round(rect.w)}x${Math.round(rect.h)}`);
  }
  if (picked.text) {
    lines.push("", `${t("browser.grab.text", "텍스트")}:`, picked.text);
  }
  const nearby = Array.isArray(picked.nearby) ? picked.nearby : [];
  if (nearby.length > 0) {
    lines.push("", `${t("browser.grab.nearby", "주변 맥락")}:`);
    for (const near of nearby) lines.push(`- ${near}`);
  }
  const styles = picked.styles || {};
  const styleLines = [];
  if (styles.display && styles.display !== "inline") styleLines.push(`display: ${styles.display}`);
  if (styles.position && styles.position !== "static") styleLines.push(`position: ${styles.position}`);
  if (styles.fontSize) styleLines.push(`font-size: ${styles.fontSize}`);
  if (styles.color) styleLines.push(`color: ${styles.color}`);
  if (styles.background && styles.background !== "rgba(0, 0, 0, 0)") {
    styleLines.push(`background: ${styles.background}`);
  }
  // Orca's Design Mode ships the pick's CSS whole; the five-line digest
  // stays only for payloads harvested before the page carried the door.
  if (picked.css) {
    lines.push("", `${t("browser.grab.css", "CSS (계산값)")}:`, "```css", picked.css, "```");
  } else if (styleLines.length > 0) {
    lines.push("", `${t("browser.grab.styles", "계산된 스타일")}:`);
    for (const styleLine of styleLines) lines.push(`  ${styleLine}`);
  }
  if (picked.html) {
    lines.push("", `${t("browser.grab.html", "HTML")}:`, "```html", picked.html, "```");
  }
  return lines.join("\n").trimEnd();
}

/* 모인 주석을 한 묶음의 말로 — 의도와 코멘트가 머리, 요소 맥락이 몸. 아티팩트의
 * 판을 보며 단 주석이면 그 판과 고칠 원본이 머리 바로 아래에 선다(t-3952). */
function formatAnnotationsText(label, url, context = "") {
  const held = browserAnnotations.get(label) ?? [];
  const lines = [t("browser.annotate.header", "브라우저 주석 — {{url}}", { url: url ?? "" })];
  if (context) lines.push(context);
  held.forEach((one, at) => {
    const intent =
      one.intent === "question"
        ? t("browser.annotate.ask", "질문")
        : t("browser.annotate.change", "변경");
    lines.push("", `${at + 1}. [${intent}] ${one.comment ?? ""}`);
    lines.push(formatGrabText(one));
  });
  return lines.join("\n").trimEnd();
}

async function deliverAnnotations(host, tab) {
  const held = browserAnnotations.get(tab.label) ?? [];
  if (held.length === 0) return;
  if (browserGrab !== null && browserGrab.label === tab.label) stopBrowserGrab(true);
  const button = host.querySelector(".browser-annotate");
  // 어디에 단 주석인지는 전달 전에 한 번 정한다 — 초안이 말하는 페이지와 기록이
  // 적는 발행물이 같은 판정에서 나온다(t-14586).
  const place = await artifactFeedbackPlace(tab);
  const batch = new Map((browserAnnotations.get(tab.label) ?? []).map((note) => [note, {
    selector: String(note.selector ?? ""), comment: String(note.comment ?? ""),
  }]));
  if (batch.size === 0) return;
  // 아티팩트의 판에 단 주석은 만든 판이 받을 곳의 기본이고(첫 줄, 초점), 초안은
  // 사람이 쓰던 입력 뒤에 붙여 넣는다 — 지우는 키도 Enter도 없다(t-11958).
  await openSendToAgent(
    button,
    formatAnnotationsText(tab.label, tab.url, place?.context ?? ""),
    async (recipient) => {
      // 전달된 주석은 떠난다 — 뱃지가 비고, 다음 묶음이 새로 모인다. 아티팩트
      // 탭에서 단 것이면 떠난 뒤에도 그 발행물의 기록에 남는다(t-11959, t-14586).
      const delivered = [...batch.values()];
      const remaining = (browserAnnotations.get(tab.label) ?? []).filter((note) => {
        const sent = batch.get(note);
        return !sent || sent.selector !== String(note.selector ?? "") || sent.comment !== String(note.comment ?? "");
      });
      if (remaining.length) browserAnnotations.set(tab.label, remaining);
      else browserAnnotations.delete(tab.label);
      refreshGrabButtons();
      await recordArtifactFeedback(place, delivered, recipient);
    },
    { submit: false, maker: artifactFactsMaker(tab.artifact), append: true },
  );
}

async function deliverGrab(button, picked) {
  // Into the agent's INPUT and no further: a grabbed element is context the
  // person usually wants to write on top of, so the Enter stays theirs
  // (live report 2026-08-14: "바로 엔터치지 않고").
  await openSendToAgent(button, formatGrabText(picked), null, { submit: false });
}

/* Everything the window can stand in FRONT of a browser pane. The scrims are
 * gathered from the markup rather than named four at a time — the review
 * caught this list at 4 of 25 (finding 5), and a permission dialog buried
 * under a native page is a dialog nobody can answer. The four full-page
 * views cover the stage without a scrim, so they are named alongside. */
const browserShades = [...document.querySelectorAll('[id$="-scrim"]')];

function browserCovered({ leavingMenu = true } = {}) {
  if (!termFloat.hidden) return true;
  // 워크스페이스 보드도 탭이 되어(2026-11-08) 제 판만 차지한다 — 옆 판의 브라우저를 가리지 않는다.
  if (browserShades.some((shade) => !shade.hidden)) return true;
  // Floating menus live in the DOM; the native pane floats ABOVE the DOM, so a
  // menu that overlaps the browser body would be swallowed by the page — live
  // report 2026-08-14: the `+` palette and the grab send-picker both vanished
  // behind NAVER. The send picker and the `+` palette are the ones that open
  // over the body, and both wear `.note-pop` and toggle the `hidden` attribute
  // (through `showing`/`closing`), so one query catches both without the false
  // positives a CSS-hidden panel would bring.
  if (document.querySelector(".note-pop:not([hidden])")) return true;
  // The pane menu is one of these too — it opens right over the body it was
  // asked from (1-g13), and a menu swallowed by the page is a menu whose
  // rows cannot be clicked. A menu that has started to close is still drawn
  // for `--motion-fast` (`closing` marks it `is-closing`): to the picture it
  // covers until it is gone, and to the keyboard (`leavingMenu: false`) it
  // does not — the person has left it.
  if (!sidebarMenu.hidden && (leavingMenu || !sidebarMenu.classList.contains("is-closing"))) return true;
  // A rail's sheet stands over the stage the same way, and under 480 px it is the only road to a panel (t-84803 r2).
  if (railSideOpen() !== null) return true;
  return stagePagesCover();
}

/* The four full-page views that stand over the whole stage while open. A pane
 * under one is on no screen, whatever its own host says — the browser's shades
 * above and an artifact's maker pane (t-11958) both ask. */
function stagePagesCover() {
  // 작업은 탭이 되어(2026-11-06) 제 판만 차지한다 — 옆 판의 브라우저를 가리지 않는다.
  return ["space-view", "settings-view", "auto-view"].some(
    (page) => el(page)?.hidden === false,
  );
}

/* The placement commands, in the order they were decided. One chain for all
 * panes: a hide that raced an older show and lost put the page back on top
 * of a dialog (finding 8), and a queue is how two async answers keep the
 * order they were asked in. A failed placement forgets what it thought it
 * said, so the next sync retries instead of trusting a lie. */
let browserPlacing = Promise.resolve();
let restoringBrowserTabs = false;

/* What the restore record may carry — exactly what the door
 * (`set_browser_open_tabs` → `normalized_browser_url`) accepts: a web
 * address or the blank page. A `file://` tab opens fine (an artifact's
 * published address, the tree's 「ZeroCode 브라우저에서 열기」) but does not
 * cross a restart: the settings file never holds a path of this machine, and
 * a record the door refused failed the WHOLE save and toasted on every tab
 * change (t-4088). */
function rememberedBrowserAddress(url) {
  return url === "" || url === BROWSER_BLANK_URL || isWebAddress(url);
}

function browserOpenTabRecords() {
  return tabs
    .filter((tab) => tab.kind === "browser" && typeof tab.url === "string"
      && rememberedBrowserAddress(tab.url))
    .map((tab) => ({
      url: tab.url,
      viewport: tab.viewport ?? null,
      // 독자는 문자열로 적는다(t-3043 §2.5): 아이폰만이 아니라 어떤 독자든
      // 재시작을 건넌다. 표의 행을 입고 태어난 판은 독자가 없다 — 다음
      // 부팅에도 표가 입히므로, 기록이 그 이름을 굳히면 안 된다.
      reader: tab.reader ?? null,
      profile: tab.profile ?? null,
      ...(tab.agentWorkspace ? { agentWorkspace: true } : {}),
    }));
}

/* 옛 파일은 주소 문자열만 적었고(1-g25 이전), 그다음 철자는 `mobile` 불리언
 * (아이폰 독자)이었다 — 비교와 복원 둘 다 두 철자를 아직 읽고, 독자는
 * 문자열 하나로 넓힌다(t-3043 §2.5). 쓰는 철자는 `reader` 뿐이다. */
function storedTabRecordOf(one) {
  if (typeof one === "string") {
    return { url: one, viewport: null, reader: null, profile: null };
  }
  const reader = typeof one.reader === "string" && one.reader !== ""
    ? one.reader
    : one.mobile === true ? MOBILE_EMULATOR_UA : null;
  return {
    url: one.url,
    viewport: one.viewport ?? null,
    reader,
    profile: one.profile ?? null,
    ...(one.agentWorkspace === true ? { agentWorkspace: true } : {}),
  };
}

function sameTabRecord(left, right) {
  return (
    left.url === right.url &&
    (left.viewport ?? null) === (right.viewport ?? null) &&
    (left.reader ?? null) === (right.reader ?? null) &&
    (left.profile ?? null) === (right.profile ?? null) &&
    (left.agentWorkspace === true) === (right.agentWorkspace === true)
  );
}

function rememberBrowserOpenTabs() {
  if (restoringBrowserTabs) return;
  const records = browserOpenTabRecords();
  const held = (browserPrefs.open_tabs ?? []).map(storedTabRecordOf);
  if (
    records.length === held.length &&
    records.every((one, at) => sameTabRecord(one, held[at]))
  ) {
    return;
  }
  browserPrefs = { ...browserPrefs, open_tabs: records };
  void commitSetting("browser.open_tabs", "set_browser_open_tabs", { tabs: records });
}

async function restoreBrowserTabs() {
  if (!browserPrefs.restore_tabs) return;
  const stored = (browserPrefs.open_tabs ?? []).map(storedTabRecordOf);
  if (stored.length === 0) return;
  restoringBrowserTabs = true;
  let dressed = false;
  try {
    for (const record of stored) {
      const before = tabs.at(-1);
      await openBrowserTab(record.url, {
        userAgent: record.reader,
        profile: record.profile ?? null,
        agentWorkspace: record.agentWorkspace === true,
        workspaceRestored: record.agentWorkspace === true,
      });
      const born = tabs.at(-1);
      // 실패한 열기는 아무도 입히지 않는다 — at(-1)은 그때 옛 탭이다.
      if (born !== before && born?.kind === "browser" && record.viewport) {
        born.viewport = record.viewport;
        dressed = true;
      }
    }
  } finally {
    restoringBrowserTabs = false;
  }
  if (dressed) syncBrowserPanes();
}

/* 판을 같은 자리·같은 주소로 다시 세운다 — 프로필(쿠키 단지)과 독자(UA)는
 * 생성 시에만 입으므로(wry), 갈아입기는 곧 재생성이다(1-g26). 탭 객체는
 * 그대로 두고 이름표만 바꿔, 스트립·본-순서·주석이 제자리를 지킨다. */
async function reopenBrowserPane(tab, { profile = tab.profile ?? null } = {}) {
  if (!browserWorkspaceLive(tab) || !browserWorkspaceCanControl(tab)) return false;
  const was = tab.label;
  const revision = tab.workspaceRevision;
  const body = groupOf(tab.pane)?.browserView?.querySelector(".browser-body");
  const seat = body?.getBoundingClientRect() ?? { x: 0, y: 0, width: 800, height: 600 };
  let label;
  try {
    label = await invoke("open_browser_pane", {
      url: tab.url ?? BROWSER_BLANK_URL,
      x: seat.x,
      y: seat.y,
      width: Math.max(seat.width, 1),
      height: Math.max(seat.height, 1),
      ...(tab.reader ? { userAgent: tab.reader } : {}),
      ...(profile ? { profile } : {}),
      ...(tab.agentWorkspace ? { agentWorkspace: true } : {}),
    });
  } catch (error) {
    showError(String(error));
    return false;
  }
  if (!browserWorkspaceLive(tab, was) || (tab.agentWorkspace
    && (tab.workspaceRevision !== revision || !browserWorkspaceCanControl(tab)))) {
    await discardBrowserOpen(label, tab.agentWorkspace === true);
    return false;
  }
  void invoke("close_browser_pane", { label: was }).catch(() => {});
  browserSaid.delete(was);
  // 무장과 주석은 판 이름에 걸려 있다 — 무장은 내리고, 주석은 새 이름으로.
  if (browserGrab?.label === was) stopBrowserGrab(true);
  if (browserAnnotations.has(was)) {
    browserAnnotations.set(label, browserAnnotations.get(was));
    browserAnnotations.delete(was);
  }
  const oldId = tab.id;
  tab.label = label;
  tab.id = "browser:" + label;
  tab.workspaceClosing = null;
  tab.workspaceCloseError = null;
  if (tab.agentWorkspace) {
    tab.workspace = null;
    tab.workspaceRevision = undefined;
    tab.workspaceLastMode = undefined;
    tab.workspacePending = null;
    tab.workspaceError = null;
    tab.workspaceOwnerChoice = "";
    tab.workspaceOwnerEditing = false;
    tab.workspaceOwnerError = false;
    tab.workspaceCaptureError = false;
    const zoom = browserZoomTarget(browserPrefs.default_zoom_level);
    if (zoom) {
      tab.zoomLevel = zoom.level;
      tab.zoom = zoom.scale;
    }
    void refreshBrowserWorkspace(tab);
  }
  tab.profile = profile ?? undefined;
  tab.loading = true;
  tab.pageTitle = null;
  if (activeTabId === oldId) activeTabId = tab.id;
  // 이름을 아는 장부들: 본-순서와 워크스페이스별 활성 탭.
  for (const [, order] of groupRecents) {
    const at = order.indexOf(oldId);
    if (at >= 0) order[at] = tab.id;
  }
  for (const [worktree, id] of activeTabByWorktree) {
    if (id === oldId) activeTabByWorktree.set(worktree, tab.id);
  }
  renderTabs();
  updateStage();
  syncBrowserPanes();
  rememberBrowserOpenTabs();
  return true;
}

/* 새 프로필의 이름을 묻는 작은 팝. 판에서 물으면 그 판이 곧장 새 단지로
 * 갈아입고, 설정 페이지에서 물으면 갈아입을 판이 없다 — 목록만 는다. */
const profilePop = document.createElement("div");
profilePop.className = "note-pop tc-pop profile-pop";
profilePop.hidden = true;
const profileInput = document.createElement("input");
profileInput.className = "tc-input";
profileInput.type = "text";
profileInput.spellcheck = false;
profilePop.appendChild(profileInput);
document.body.appendChild(profilePop);
let profileAsking = null;

function closeProfilePop() {
  closing(profilePop);
  profileAsking = null;
}

function askNewBrowserProfile(at, tab) {
  profileAsking = tab ?? null;
  profileInput.value = "";
  profileInput.placeholder = t("browser.profileName", "프로필 이름");
  showing(profilePop);
  const width = profilePop.getBoundingClientRect().width;
  profilePop.style.left = `${Math.min(Math.max(8, at.left), window.innerWidth - width - 8)}px`;
  profilePop.style.top = `${Math.min(at.bottom + 6, window.innerHeight - 80)}px`;
  profileInput.focus();
}

profileInput.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    event.preventDefault();
    closeProfilePop();
    return;
  }
  if (event.key !== "Enter") return;
  event.preventDefault();
  const name = profileInput.value.trim();
  const tab = profileAsking;
  if (!name) {
    closeProfilePop();
    return;
  }
  void invoke("create_browser_profile", { name })
    .then(async (made) => {
      closeProfilePop();
      await refreshBrowserProfiles();
      paintBrowserProfiles();
      if (made?.id && tab) await reopenBrowserPane(tab, { profile: made.id });
    })
    .catch((error) => showError(String(error)));
});
dismissable(profilePop, closeProfilePop, ".browser-menu");

/* ---- 쿠키 가져오기 (지시서 C3) --------------------------------------------
 *
 * Orca의 'imported' 프로필 흐름을 우리 프로필 단지 위에 얹은 것. 세 걸음이
 * 전부 기존 사이드바 메뉴 기계로 걷는다: 소스 브라우저 → (여럿일 때만) 소스
 * 프로필 → 대상 프로필. 대상은 우리가 mint한 프로필만이다 — 기본 저장소는
 * C2의 담장(`browser_profile_store`) 밖이고, 그 담장이 곧 보안 검사다.
 *
 * 주입 시점 계약(메모 19): 가져온 쿠키는 스테이징에 앉고, 그 프로필의 판이
 * 다음에 태어날 때 마신다. 그래서 요약 카드가 "다시 열면 적용" 문장을 들고,
 * 그 프로필의 판이 이미 열려 있으면 그 자리에서 다시 여는 단추를 내민다. */
const cookieImportPop = document.createElement("div");
cookieImportPop.className = "note-pop tc-pop cookie-import-pop";
cookieImportPop.id = "cookie-import-pop";
cookieImportPop.setAttribute("role", "dialog");
cookieImportPop.hidden = true;
document.body.appendChild(cookieImportPop);

function closeCookieImportPop() {
  closing(cookieImportPop);
}

async function askCookieImport(box, target) {
  let sources;
  try {
    sources = await invoke("cookie_sources");
  } catch (error) {
    showError(String(error));
    return;
  }
  const at = () => [box.left, box.bottom + 4];
  const pickTarget = (family, profile) => {
    // 대상을 아는 채로 불렸으면 마지막 질문이 없다 — 설정 페이지에서는 누른
    // 행이 곧 대상이고, 도구모음에서는 프로필 위에 서 있는 판이 그렇다
    // (메모 19). 둘 다 아니면 어느 단지로 갈지 여기서 묻는다.
    if (target) {
      void runCookieImport(family, profile, target, box);
      return;
    }
    if (!browserProfiles.length) {
      toast(
        t("browser.importNeedProfile", "먼저 새 프로필을 만들어 주세요 — 가져오기는 프로필 단지에만 앉습니다"),
        "halt",
      );
      return;
    }
    openSidebarMenu(...at(), [
      { label: t("browser.importTarget", "어느 프로필로 가져올까요"), disabled: true, run: () => {} },
      ...browserProfiles.map((held) => ({
        label: held.name,
        run: () => void runCookieImport(family, profile, held.id, box),
      })),
    ]);
  };
  const pickProfile = (source) => {
    // 프로필이 하나뿐이거나 아예 없으면(사파리) 물을 것이 없다.
    if ((source.profiles?.length ?? 0) <= 1) {
      pickTarget(source.family, source.profiles?.[0]?.directory ?? null);
      return;
    }
    openSidebarMenu(...at(), [
      { label: source.label, disabled: true, run: () => {} },
      ...source.profiles.map((held) => ({
        label: held.name,
        run: () => pickTarget(source.family, held.directory),
      })),
    ]);
  };
  const sourceRows = (sources ?? []).map((source) => ({
    label: source.label,
    run: () => pickProfile(source),
  }));
  // 파일에서 가져오기는 대상 프로필을 아는 자리(설정 카드)에서만 선다 —
  // 브라우저가 하나도 없어도 파일은 언제나 있을 수 있다(원본의 "From File…").
  const fileRow = target
    ? [{
      label: t("browser.importFromFile", "파일에서 가져오기…"),
      run: () => void runCookieFileImport(target, box),
    }]
    : [];
  if (!sourceRows.length && !fileRow.length) {
    toast(t("browser.importNoSources", "가져올 브라우저를 찾지 못했습니다"), "halt");
    return;
  }
  openSidebarMenu(...at(), [
    { label: t("browser.importFrom", "브라우저에서 가져오기"), disabled: true, run: () => {} },
    ...sourceRows,
    ...fileRow,
  ]);
}

async function runCookieImport(family, profile, target, box) {
  // macOS에서 Chromium계는 이 호출이 키체인 프롬프트를 띄운다 — 조용히
  // 멈춘 것처럼 보이는 시간에 이름을 붙여 둔다.
  toast(t("browser.importBusy", "쿠키를 읽는 중 — 키체인 확인이 필요할 수 있습니다"));
  // 설정 카드의 이 프로필 줄이 "가져오는 중…"으로 잠긴다 — 키체인 프롬프트와
  // SQLite 사본이 도는 시간에 이름을 준다(원본의 importState.importing).
  browserImportingId = target;
  paintBrowserProfiles();
  let summary;
  try {
    summary = await invoke("import_browser_cookies", { family, profile, target }, { hand: handNow() });
  } catch (error) {
    browserImportingId = null;
    paintBrowserProfiles();
    showError(String(error));
    return;
  }
  // 그 프로필의 "마지막으로 가져온 곳"이 방금 달라졌다. 목록은 한 곳에서만
  // 그려지므로 설정 페이지가 열려 있든 아니든 여기서 따라 그린다.
  browserImportingId = null;
  // 같은 누름에 옮긴 북마크가 그 프로필의 판에 바로 선다 — 다시 열 필요가 없다.
  if (summary?.profileData) void loadBrowserBookmarks(target);
  await refreshBrowserProfiles();
  paintBrowserProfiles();
  showCookieImportSummary(target, summary, box);
}

/* 파일(Netscape cookies.txt)에서 가져오기 — 시스템 손이 파일 선택을 열고
 * (import_cookie_file), 나머지는 브라우저 가져오기와 같은 자리로 걷는다.
 * 선택을 닫으면(취소) summary가 null이라 조용히 물러난다(원본 계약). */
async function runCookieFileImport(target, box) {
  browserImportingId = target;
  paintBrowserProfiles();
  let summary;
  try {
    summary = await invoke("import_cookie_file", { target }, { hand: handNow() });
  } catch (error) {
    browserImportingId = null;
    paintBrowserProfiles();
    showError(String(error));
    return;
  }
  browserImportingId = null;
  await refreshBrowserProfiles();
  paintBrowserProfiles();
  if (summary === null) return;
  showCookieImportSummary(target, summary, box);
}

function showCookieImportSummary(target, summary, box) {
  cookieImportPop.replaceChildren();
  const line = (words, quiet) => {
    const said = document.createElement("p");
    said.className = quiet ? "cookie-import-quiet" : "cookie-import-line";
    said.textContent = words;
    cookieImportPop.appendChild(said);
  };
  line(
    t("browser.importDone", "쿠키 {{imported}}/{{total}}개 가져옴 · 도메인 {{domains}}곳", {
      imported: summary.importedCookies,
      total: summary.totalCookies,
      domains: summary.domains?.length ?? 0,
    }),
  );
  // 같은 누름에 옮긴 프로필 자료(t-79331) — 브라우저에서 읽었을 때만 선다.
  // 결제 카드와 비밀로 보이는 입력값은 옮기지 않는다: 그 수를 숨기지 않는다.
  const carried = summary.profileData;
  if (carried) {
    line(t("browser.importProfileData", "북마크 {{bookmarks}}개 · 주소 {{addresses}}개 · 입력값 {{entries}}개 가져옴", {
      bookmarks: carried.bookmarks,
      addresses: carried.addresses ?? 0,
      entries: carried.autofillEntries ?? 0,
    }));
    if (carried.heldBack > 0) {
      line(t("browser.importHeldBack", "결제 카드·비밀로 보이는 입력값 {{count}}건은 옮기지 않음", {
        count: carried.heldBack,
      }), true);
    }
  }
  // 그 몫을 읽지 못했으면 말없이 빠지지 않는다 — 북마크와 주소는 각자 읽고 각자
  // 까닭을 말한다. 시스템 손은 몫마다 까닭의 종류만 싣고, 사람 말은 여기서
  // 고른다. 같은 까닭이면 한 줄에 두 몫을 묶는다. 자세한 글자는 창 로그에 있다.
  const skippedParts = summary.profileDataSkipped;
  if (skippedParts && typeof skippedParts === "object") {
    const byReason = new Map();
    [
      ["bookmarks", t("browser.importPartBookmarks", "북마크")],
      ["addresses", t("browser.importPartAddresses", "주소")],
    ].forEach(([part, word]) => {
      const reason = skippedParts[part];
      if (reason) byReason.set(reason, [...(byReason.get(reason) ?? []), word]);
    });
    byReason.forEach((words, reason) => {
      const what = words.join(" · ");
      const said = {
        locked: () => t("browser.importProfileDataLocked", "{{what}}: 읽지 못함 — 브라우저가 그 파일을 쓰고 있었습니다. 브라우저를 끄고 다시 가져오세요", { what }),
        unsaved: () => t("browser.importProfileDataUnsaved", "{{what}}: 저장하지 못해 옮기지 않음 — 디스크 빈 공간을 확인하세요", { what }),
      }[reason]
        ?? (() => t("browser.importProfileDataUnreadable", "{{what}}: 파일을 읽지 못해 옮기지 않음", { what }));
      line(said(), true);
    });
  }
  // 숨기지 않는 세 가지 — Orca도 요약에 같은 셋을 신는다
  // (browser-workspace-types.ts:139-160).
  if (summary.googleCookiesSkipped > 0) {
    line(
      t("browser.importGoogleSkipped", "구글 계정 결속 쿠키 {{count}}개는 옮기지 않음", {
        count: summary.googleCookiesSkipped,
      }),
      true,
    );
  }
  if (summary.partitionSkippedCookies > 0) {
    line(
      t("browser.importPartitionSkipped", "파티션 저장소 쿠키 {{count}}개는 충실히 옮길 수 없어 건너뜀", {
        count: summary.partitionSkippedCookies,
      }),
      true,
    );
  }
  if (summary.warning?.code === "cookies-undecryptable") {
    line(
      t("browser.importUndecryptable", "{{count}}개는 풀 수 없었습니다 — 소스 브라우저를 완전히 종료하고 다시 시도해 보세요", {
        count: summary.warning.failedCookies,
      }),
      true,
    );
  }
  line(t("browser.importReopenHint", "이 프로필의 브라우저를 다시 열면 적용됩니다"), true);
  // 그 프로필로 이미 열린 판이 있으면, 그 자리에서 들이켜게 한다.
  const drinking = tabs.filter((one) => one.kind === "browser" && one.profile === target);
  if (drinking.length) {
    const now = document.createElement("button");
    now.type = "button";
    now.className = "btn cookie-import-reopen";
    now.textContent = t("browser.importReopenNow", "지금 다시 열기");
    now.addEventListener("click", () => {
      for (const one of drinking) void reopenBrowserPane(one, { profile: target });
      closeCookieImportPop();
    });
    cookieImportPop.appendChild(now);
  }
  showing(cookieImportPop);
  const width = cookieImportPop.getBoundingClientRect().width;
  cookieImportPop.style.left = `${Math.min(Math.max(8, box.left), window.innerWidth - width - 8)}px`;
  cookieImportPop.style.top = `${Math.min(box.bottom + 6, window.innerHeight - 200)}px`;
}

dismissable(cookieImportPop, closeCookieImportPop, ".browser-menu", ".browser-profile-import");

/* ---- 폼 채움 띠 (t-79331 ③) -----------------------------------------------
 *
 * 새 문서가 다 뜨면 시스템 손에게 한 번 묻는다: 이 페이지의 폼에 내밀 저장된
 * 주소가 있는가. 그 프로필로 가져온 주소가 없으면 묻지도 않는다 — 대부분의
 * 페이지가 여기서 끝난다. 고르면 시스템 손이 값을 칸에 직접 쓰고, 돌아오는
 * 것은 몇 칸에 들어갔는지뿐이다. 채움은 사람의 손만 한다(person-only). 띠의
 * 모양은 판을 밀어내는 한 줄 — 말, 고르는 단추들, 닫기.
 *
 * 주소 단추는 주소 칸만 채운다. 입력했던 값은 칸 이름으로만 이어지고 어느
 * 사이트에서 쳤는지 모르므로, 값마다 따로 선 단추를 사람이 눌렀을 때 그 이름의
 * 칸에만 간다. 채운 단추는 띠에서 빠지고 남은 단추는 그대로 선다. */

/* 시스템 손의 답을 띠의 상태로: 고를 주소와 입력값, 이미 채운 것, 지금까지
 * 채운 칸 수, 마지막 누름이 아무 칸도 못 채웠으면 그 단추의 종류. */
function newFillOffer(url, found) {
  return {
    url,
    candidates: found?.addresses ?? [],
    entries: found?.entries ?? [],
    addressDone: false,
    entriesDone: [],
    report: { fields: 0, entries: 0 },
    failed: null,
  };
}

async function offerSavedAddresses(tab, url) {
  if (!/^https?:/i.test(url ?? "") || tab.artifact || !tab.profile) return;
  const carried = browserProfiles.find((one) => one.id === tab.profile)?.imported;
  if (!(carried?.addresses > 0)) return;
  let found;
  try {
    found = await invoke("browser_address_candidates", { label: tab.label });
  } catch {
    // 띠가 없는 것은 실패가 아니다 — 판은 평소처럼 쓰인다.
    return;
  }
  // 묻는 사이 문서가 또 떠났으면 그 답은 옛 문서의 것이다.
  if (tab.url !== url || !Array.isArray(found?.addresses) || found.addresses.length === 0) return;
  tab.fillOffer = newFillOffer(url, found);
  if (stillShowing(tab)) paintBrowserView(tab);
}

/* 사람이 누른 단추 하나를 시스템 손에게 맡기고, 채운 칸 수를 띠에 더한다.
 * ask는 누름과 같은 틱에 불린다 — 그 안의 handNow()가 이 누름의 손을 읽는다. */
async function fillFromBar(tab, kind, ask, done) {
  const offer = tab.fillOffer;
  if (!offer) return;
  let report = null;
  try {
    report = await ask();
  } catch (error) {
    showError(String(error));
  }
  if (tab.fillOffer !== offer) return;
  const fields = report?.fields ?? 0;
  const entries = report?.entries ?? 0;
  offer.report = { fields: offer.report.fields + fields, entries: offer.report.entries + entries };
  offer.failed = fields + entries > 0 ? null : kind;
  if (!offer.failed) done(offer);
  if (stillShowing(tab)) paintBrowserView(tab);
}

function fillSavedAddress(tab, candidate) {
  const ask = () =>
    invoke("browser_address_fill", { label: tab.label, id: candidate.id }, { hand: handNow() });
  return fillFromBar(tab, "address", ask, (offer) => {
    offer.addressDone = true;
  });
}

function fillSavedEntry(tab, entry) {
  const ask = () =>
    invoke("browser_entry_fill", { label: tab.label, name: entry.name }, { hand: handNow() });
  return fillFromBar(tab, "entry", ask, (offer) => {
    offer.entriesDone.push(entry.name);
  });
}

let browserFillPickSeq = 0;

/* 띠의 고르는 단추 하나. 글자와 풍선 말은 사람이 고를 때 읽는 이름·주소·값이다.
 * 접근성 이름은 몇 번째인지만 말한다 — self-act의 look이 이 이름을 에이전트에게
 * 답하므로(data-private-words) 사람의 주소가 글자로 가지 않는다. 화면 낭독기는
 * 그 글자를 설명으로 읽는다. */
function fillBarPick(look, words, tip, name, run) {
  const pick = document.createElement("button");
  pick.type = "button";
  pick.className = `browser-fillbar-act ${look}`;
  pick.dataset.privateWords = "";
  const shown = document.createElement("span");
  shown.id = `browser-fillbar-pick-${++browserFillPickSeq}`;
  shown.textContent = words;
  pick.appendChild(shown);
  pick.dataset.tip = tip;
  pick.setAttribute("aria-label", name);
  pick.setAttribute("aria-describedby", shown.id);
  pick.addEventListener("click", run);
  return pick;
}

function fillBarWords(offer) {
  const { fields, entries } = offer.report;
  if (offer.failed === "entry") return t("browser.fill.failedEntry", "입력했던 값을 채우지 못했습니다");
  if (offer.failed) return t("browser.fill.failed", "저장된 주소를 채우지 못했습니다");
  if (fields > 0 && entries > 0) {
    return t("browser.fill.filledEntries", "{{fields}}칸에 주소, {{entries}}칸에 입력했던 값을 채웠습니다. 제출은 직접 하세요", {
      fields,
      entries,
    });
  }
  if (fields > 0) return t("browser.fill.filled", "{{fields}}칸에 주소를 채웠습니다. 제출은 직접 하세요", { fields });
  if (entries > 0) {
    return t("browser.fill.filledOnlyEntries", "{{entries}}칸에 입력했던 값을 채웠습니다. 제출은 직접 하세요", { entries });
  }
  return t("browser.fill.offer", "이 페이지에 채울 수 있는 저장된 주소");
}

function paintBrowserFillBar(bar, tab) {
  const offer = tab.fillOffer;
  bar.hidden = !offer;
  if (!offer) {
    bar.replaceChildren();
    delete bar.dataset.key;
    return;
  }
  const addresses = offer.addressDone ? [] : offer.candidates;
  const entries = offer.entries.filter((one) => !offer.entriesDone.includes(one.name));
  // 같은 모양이면 다시 짓지 않는다 — 판 그리기마다 같은 노드를 지우고 쓰지 않게.
  const key = JSON.stringify([
    offer.url, addresses.map((one) => one.id), entries.map((one) => one.name),
    offer.report.fields, offer.report.entries, offer.failed,
  ]);
  if (bar.dataset.key === key) return;
  bar.dataset.key = key;
  const words = document.createElement("span");
  words.className = "browser-fillbar-words";
  words.textContent = fillBarWords(offer);
  const acts = document.createElement("div");
  acts.className = "browser-fillbar-acts";
  addresses.forEach((candidate, at) => {
    acts.appendChild(fillBarPick(
      "is-primary",
      candidate.label,
      t("browser.fill.pick", "{{label}} 채우기", { label: candidate.label }),
      t("browser.fill.pickNth", "저장된 주소 {{n}} 채우기", { n: at + 1 }),
      () => void fillSavedAddress(tab, candidate),
    ));
  });
  entries.forEach((entry, at) => {
    acts.appendChild(fillBarPick(
      "is-entry",
      t("browser.fill.entry", "입력값 · {{label}}", { label: entry.label }),
      t("browser.fill.entryTip", "입력했던 값을 {{name}} 칸에 채우기", { name: entry.name }),
      t("browser.fill.entryNth", "입력했던 값 {{n}} 채우기", { n: at + 1 }),
      () => void fillSavedEntry(tab, entry),
    ));
  });
  const dismiss = document.createElement("button");
  dismiss.type = "button";
  dismiss.className = "browser-fillbar-act";
  dismiss.textContent = t("app.close", "닫기");
  dismiss.addEventListener("click", () => {
    tab.fillOffer = null;
    if (stillShowing(tab)) paintBrowserView(tab);
  });
  acts.appendChild(dismiss);
  bar.replaceChildren(words, acts);
}

/* ---- 북마크 (t-79331 ④) ---------------------------------------------------
 *
 * 프로필마다 가져온 크롬 북마크. 시스템 손의 저장소에서 오고, 그 프로필의 판을
 * 처음 그릴 때 한 번 묻는다; 가져오기가 끝나면 그 프로필 것만 다시 묻는다.
 * 북마크 줄은 즐겨찾기 바를 크롬 순서대로 세우고, 폴더는 한 단계만 —
 * 폴더 단추가 그 안의 북마크를 메뉴로 편다. 줄 끝의 「모든 북마크」가 줄에
 * 다 서지 못한 것과 기타·모바일 북마크까지 잇는다. */

const browserBookmarks = new Map();
let browserBookmarksRevision = 0;

function bookmarksOf(tab) {
  if (!tab?.profile) return [];
  const held = browserBookmarks.get(tab.profile);
  if (held === undefined) {
    void loadBrowserBookmarks(tab.profile);
    return [];
  }
  return held;
}

async function loadBrowserBookmarks(profile) {
  // 묻는 동안 빈 목록이 선다 — 그 사이의 그리기가 같은 질문을 또 하지 않게.
  if (!browserBookmarks.has(profile)) browserBookmarks.set(profile, []);
  let found = [];
  try {
    found = (await invoke("browser_bookmarks", { profile })) ?? [];
  } catch {
    // 북마크가 없는 것은 실패가 아니다 — 판은 줄 없이 평소처럼 쓰인다.
    found = [];
  }
  browserBookmarks.set(profile, Array.isArray(found) ? found : []);
  browserBookmarksRevision += 1;
  for (const one of tabs) {
    if (one.kind === "browser" && one.profile === profile && stillShowing(one)) paintBrowserView(one);
  }
}

/* 한 뿌리의 북마크를 크롬이 보여 주는 순서의 줄로: 폴더 밖 북마크는 그대로,
 * 첫 단계 폴더는 처음 선 자리에 한 번. */
function bookmarkShelf(list) {
  const shelf = [];
  const folders = new Map();
  for (const one of list) {
    if (!one.folder) {
      shelf.push({ link: one });
      continue;
    }
    let folder = folders.get(one.folder);
    if (!folder) {
      folder = { folder: one.folder, links: [] };
      folders.set(one.folder, folder);
      shelf.push(folder);
    }
    folder.links.push(one);
  }
  return shelf;
}

function bookmarkWords(one) {
  return one.title || one.url;
}

/* 한 폴더의 북마크를 메뉴로 — 폴더 단추와 「모든 북마크」가 같은 손을 쓴다. */
function openBookmarkFolder(tab, links, at) {
  openSidebarMenu(at.left, at.bottom + 4, links.map((one) => ({
    label: bookmarkWords(one),
    run: () => submitBrowserAddress(tab, one.url),
  })));
}

/* 한 뿌리의 줄을 메뉴 행으로: 북마크는 여는 행, 폴더는 그 폴더를 펴는 행. */
function bookmarkShelfItems(tab, shelf, at) {
  return shelf.map((slot) => slot.link
    ? { label: bookmarkWords(slot.link), run: () => submitBrowserAddress(tab, slot.link.url) }
    : { label: `${slot.folder} ›`, run: () => openBookmarkFolder(tab, slot.links, at) });
}

function openAllBookmarks(tab, at) {
  const list = bookmarksOf(tab);
  const items = bookmarkShelfItems(tab, bookmarkShelf(list.filter((one) => one.root === "bar")), at);
  for (const [root, caption] of [
    ["other", t("browser.bookmarksOther", "기타 북마크")],
    ["mobile", t("browser.bookmarksMobile", "모바일 북마크")],
  ]) {
    const held = list.filter((one) => one.root === root);
    if (!held.length) continue;
    if (items.length) items.push({ separator: true });
    items.push({ caption });
    items.push(...bookmarkShelfItems(tab, bookmarkShelf(held), at));
  }
  openSidebarMenu(at.left, at.bottom + 4, items);
}

function paintBrowserBookmarks(strip, tab) {
  const list = bookmarksOf(tab);
  strip.hidden = list.length === 0;
  if (strip.hidden) {
    strip.replaceChildren();
    delete strip.dataset.key;
    return;
  }
  // 같은 목록이면 다시 짓지 않는다 — 판 그리기마다 단추를 지우고 세우지 않게.
  const key = `${tab.label}|${tab.profile}|${browserBookmarksRevision}`;
  if (strip.dataset.key === key) return;
  strip.dataset.key = key;
  const row = document.createElement("div");
  row.className = "browser-bookmarks-row";
  for (const slot of bookmarkShelf(list.filter((one) => one.root === "bar"))) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "browser-bookmark";
    const words = document.createElement("span");
    words.className = "browser-bookmark-words";
    if (slot.link) {
      words.textContent = bookmarkWords(slot.link);
      button.dataset.tip = slot.link.url;
      button.addEventListener("click", () => submitBrowserAddress(tab, slot.link.url));
    } else {
      button.classList.add("is-folder");
      button.innerHTML = icon("folder");
      words.textContent = slot.folder;
      button.setAttribute("aria-haspopup", "menu");
      button.addEventListener("click", (event) => {
        openBookmarkFolder(tab, slot.links, event.currentTarget.getBoundingClientRect());
      });
    }
    button.appendChild(words);
    row.appendChild(button);
  }
  const all = document.createElement("button");
  all.type = "button";
  all.className = "browser-bookmark browser-bookmarks-all";
  all.innerHTML = icon("bookmark");
  all.setAttribute("aria-haspopup", "menu");
  all.dataset.i18nTitle = "browser.bookmarksAll";
  all.dataset.i18nAria = "browser.bookmarksAll";
  all.dataset.tip = t("browser.bookmarksAll", "모든 북마크");
  all.setAttribute("aria-label", t("browser.bookmarksAll", "모든 북마크"));
  all.addEventListener("click", (event) => openAllBookmarks(tab, event.currentTarget.getBoundingClientRect()));
  strip.replaceChildren(row, all);
}

/* Tell the backend where every browser pane is and whether it may be seen —
 * the ONE place that answer is computed. The native view floats above the
 * window's surface, so every overlay must push it out of the way; the
 * observer below fires this on each of those doors without owning any of
 * them. */
function syncBrowserPanes() {
  const covered = browserCovered();
  const yard = stage.getBoundingClientRect();
  for (const tab of tabs) {
    if (tab.kind !== "browser") continue;
    const host = groupOf(tab.pane)?.browserView;
    const visible = !covered && host && !host.hidden && !tab.marking &&
      tab.worktree === activeWorktreePath && activeTabIn(tab.pane)?.id === tab.id;
    const control = browserWorkspaceCanControl(tab);
    // 사람이 에이전트의 작업 탭을 지켜보면 판 자체가 방패 밑에 선다(t-66513).
    const watching = !control && browserWorkspaceWatchesLive(tab);
    if (visible && !document.hidden && control) scheduleBrowserRetry(tab);
    else cancelBrowserRetry(tab);
    const body =
      !covered &&
      host &&
      !host.hidden &&
      !document.hidden &&
      (control || watching) &&
      // 마크업 중엔 편집기가 그 사각형의 주인이다 — 판은 눕는다.
      !tab.marking &&
      // 다시 발행된 새 판을 덮개 뒤에서 준비하는 동안도 눕는다(t-59665 ⑦).
      !tab.artifactSwap &&
      // 지켜보는 판은 불러오기 실패도 페이지 제 화면으로 보인다 — 실패 칸은 조작하는 사람의 것이다.
      (watching || !tab.navFailure) &&
      tab.worktree === activeWorktreePath &&
      activeTabIn(tab.pane)?.id === tab.id
        ? host.querySelector(".browser-body")
        : null;
    const raw = body?.getBoundingClientRect();
    // 무대 밖은 없다: 어떤 낡은 좌표도 무대 사각형을 넘어 칠하지 못한다 —
    // 넘친 판은 파일 레일을 덮는 흰 면이 됐다(라이브 보고 2026-08-14 #64).
    const fenced = raw
      ? {
          x: Math.max(raw.x, yard.x),
          y: Math.max(raw.y, yard.y),
          width: Math.max(0, Math.min(raw.right, yard.right) - Math.max(raw.x, yard.x)),
          height: Math.max(0, Math.min(raw.bottom, yard.bottom) - Math.max(raw.y, yard.y)),
        }
      : null;
    const rect =
      fenced && fenced.width > 0 && fenced.height > 0
        ? viewportBox(fenced, tab.viewport ?? null)
        : null;
    // 아티팩트 페이지의 여는 시계는 판이 보이는 시간만 센다(t-59665 ⑤·⑧).
    if (tab.artifact) artifactOpenTick(tab, rect !== null && !document.hidden);
    // 프리셋도 열쇠의 일부 — 같은 몸에서 프리셋만 바뀐 판은 다시 놓여야 한다.
    // 방패의 차림(낱말·색)도 그렇다 — 언어나 테마가 바뀌면 다시 놓는다(t-66513).
    const dress = rect && watching ? browserWorkspaceShieldDress() : null;
    const said = rect
      ? [Math.round(rect.x), Math.round(rect.y), Math.round(rect.width), Math.round(rect.height), tab.viewport ?? "",
        dress ? JSON.stringify(dress) : ""].join(",")
      : "hidden";
    if (browserSaid.get(tab.label) === said) continue;
    browserSaid.set(tab.label, said);
    const label = tab.label;
    const place = rect
      ? { label, x: rect.x, y: rect.y, width: rect.width, height: rect.height, shown: true, ...(dress ? { watch: dress } : {}) }
      : { label, x: 0, y: 0, width: 1, height: 1, shown: false };
    const shading = rect === null && artifactShadeWanted(tab, host, covered);
    browserPlacing = browserPlacing.then(async () => {
      if (shading && host._browserTab === tab && artifactShadeWanted(tab, host, browserCovered())) {
        await layArtifactShade(tab, host);
      }
      const currentHost = groups.get(tab.pane)?.browserView;
      const stillControl = browserWorkspaceCanControl(tab);
      const canShow = browserWorkspaceLive(tab, label) && !document.hidden && !browserCovered()
        && browserSaid.get(label) === said
        && (place.watch ? !stillControl && browserWorkspaceWatchesLive(tab) : stillControl)
        && currentHost && !currentHost.hidden
        && !tab.marking && !tab.artifactSwap && (place.watch || !tab.navFailure) && tab.worktree === activeWorktreePath
        && activeTabIn(tab.pane)?.id === tab.id;
      const currentPlace = place.shown && !canShow ? { ...place, shown: false } : place;
      if (currentPlace !== place && browserSaid.get(label) === said) browserSaid.delete(label);
      try {
        await invoke("browser_place", currentPlace);
        if (currentPlace.shown) liftArtifactShadeAfterPane(tab, currentHost ?? host);
      } catch {
        browserSaid.delete(label);
        if (browserWorkspaceLive(tab, label) && tab.agentWorkspace) {
          // A shield that did not stand leaves the tab's state as it was: the
          // watch goes on by snapshots (t-66513).
          if (currentPlace.watch && currentPlace.shown) tab.workspaceLiveError = true;
          else {
            tab.workspace = null;
            tab.workspaceError = "placement";
          }
          if (currentHost?._browserTab === tab) paintBrowserWorkspace(currentHost, tab);
          syncBrowserWorkspaceCapture();
          await invoke("browser_place", { ...currentPlace, shown: false }).catch(() => {});
        }
      }
    });
  }
  syncBrowserWorkspaceCapture();
  paintBrowserWorkspaceChrome();
  releaseAsideWithoutBrowserBeside();
}

/* A rough seat for the pane's first frame — the leaf's rect, minus a toolbar
 * measured properly one paint later. The sync corrects any error before the
 * page has pixels to show, so this only decides where the FIRST flash lands. */
const BROWSER_TOOLBAR_GUESS = 37;

/* The group already standing to the RIGHT of this one: the nearest ancestor
 * split whose left-right FIRST half holds it has a right-hand neighbour, and
 * that neighbour's first leaf is the seat (`findReusableRightSplitTarget`,
 * shutdown-checkpoint-guard-DjeYIuhi.js:270). A group already rightmost has
 * no such seat and answers null. */
function stageRightOf(node, target) {
  if (node.type === "leaf") return { holds: node.group === target, seat: null };
  const first = stageRightOf(node.first, target);
  if (first.holds) {
    return {
      holds: true,
      seat:
        first.seat ??
        (node.direction === "horizontal" ? stageGroups(node.second)[0] : null),
    };
  }
  return stageRightOf(node.second, target);
}

/* Add a stage neighbour to `group` on the requested layout axis. Used when
 * Setup must split beside a lane, which is a terminal surface but not a leaf
 * in a terminal tab's internal pane tree. */
function splitStageBeside(group, direction) {
  if (!activeTabIn(group)) return null;
  const box = groupOf(group)?.el?.getBoundingClientRect();
  if (!box || box.width === 0 || box.height === 0) return null;
  const added = nextGroupId;
  nextGroupId += 1;
  setStageTree(
    splitStageLeaf(stageTree(), group, added, direction, "second"),
  );
  return added;
}

function splitStageBesideFocused(direction) {
  return splitStageBeside(focusedPane, direction);
}

/* The stage seats a newcomer the way Orca's rightSplit placement does:
 * an existing seat to the RIGHT of `group` is reused — the new surface joins
 * that group as a tab instead of carving another sliver (live report
 * 2026-08-14: "3분활로 열리는데 보기가 힘들어") — and only a rightmost group
 * builds a new split, rightward, the newcomer second. Returns the group id,
 * or null when the stage has nothing to divide — an empty stage just opens a
 * tab. Beside the focus for what the person opens; beside the pane that
 * asked for what an agent opens (t-6379). */
function standBeside(group) {
  if (!activeTabIn(group)) return null;
  const reused = stageRightOf(stageTree(), group).seat;
  if (reused !== null) return reused;
  return splitStageBeside(group, "horizontal");
}

function standBesideFocused() {
  return standBeside(focusedPane);
}

/* 이보다 좁은 판은 반으로 나누면 둘 다 못 쓴다: 옆 자리 대신 같은 그룹의 탭. 발행한 아티팩트가 만든 판 옆에
 * 설 때의 문턱이고(t-11958), 아무도 나눠 달라고 하지 않은 브라우저가 옆에 설 때의 문턱이다. */
const STAGE_BESIDE_MIN_PX = 720;

/* 아무도 나눠 달라고 하지 않은 서피스의 옆 자리: 오른쪽에 이미 선 자리가 있으면 그 자리, 없으면 나눌 만큼
 * 넓은 그룹만 나눈다. 좁은 그룹은 null — 새 서피스는 그 그룹의 탭이 된다. 링크, 로그인 페이지, 찾은 dev 서버가
 * 이 길로 선다. 창의 기본 크기에서 무대(649px)를 320px 둘로 가르던 것이 이 규칙이 없던 탓이다(2026-11-25
 * 실측). 제 말로 옆을 청하는 문 — 팔레트의 「옆에 분할」, 제목 줄의 「옆에 작업 보기」 — 은 사람의 손이라
 * `standBesideFocused` 그대로 좁은 그룹도 나눈다. */
function standBesideWithRoom(group) {
  if (!activeTabIn(group)) return null;
  if (stageRightOf(stageTree(), group).seat === null
    && (groupOf(group)?.el?.getBoundingClientRect().width ?? 0) < STAGE_BESIDE_MIN_PX) return null;
  return standBeside(group);
}

/* 옆에 선 브라우저와 오른쪽 열(2026-11-25). 브라우저가 옆 그룹에 서면 무대의 반을 쓴다 — 2560px 창에서 960px,
 * 그 곁의 오른쪽 열(대화 · 쌓인 일 · 파일 · 세션 기록 · 소스 컨트롤 · 내용 검색 · 검사의 일곱 탭)이 350px이었다. 브라우저가 옆 그룹의 앞 탭으로
 * 「도착할 때」 한 번 그 열을 접어 폭까지 페이지에 준다(1135px). 탭을 오갈 때마다 접지는 않는다. 어느
 * 브라우저도 옆에 보이지 않게 되면 되돌린다. 사람이 그 사이 열의 단추로 다시 열었으면 그때부터 사람의 것이다
 * — 연 채로 두고, 그 뒤에 사람이 접은 것도 건드리지 않는다. 사람이 미리 접어 둔 열, 레일로 선 열(좁은 창)은
 * 처음부터 건드리지 않는다. 접힌 동안에는 그 열의 검사 폴러도 쉰다(`setPanelFolded` → `syncChecksPoller`). */
let browserFoldedAside = false;

/* 옆에 보이는 브라우저가 있는가: 무대가 둘 이상으로 나뉘어 있고, 이 워크트리의 브라우저가 제 그룹의 앞 탭이다. */
function browserShowsBeside() {
  return stageGroups().length > 1 && tabs.some((tab) => tab.kind === "browser"
    && tab.worktree === activeWorktreePath && activeTabIn(tab.pane)?.id === tab.id);
}

/* `shownBefore`는 이 브라우저가 서기 전에 물은 `browserShowsBeside()`다. 이미 하나가 옆에 보이던 자리에 또 하나가
 * 오는 것은 「도착」이 아니다 — 열은 그때의 모습 그대로 둔다. 접어 둔 것이면 접힌 채고, 사람이 그 사이 다시 편
 * 것이면 편 채다: 사람의 다시 폄은 다음 배치가 표시를 내리므로, 여기서 다시 접으면 방금 편 일곱 탭을 덮는다. */
function foldAsideForBrowserBeside(shownBefore) {
  if (shownBefore || browserFoldedAside || folded.aside || rails.aside) return;
  browserFoldedAside = true;
  setPanelFolded("aside", true);
}

/* 판을 놓을 때마다 묻는다: 접어 둔 열이 아직 이 파일의 것인가, 되돌릴 때인가. 열이 펴져 있으면 사람이 연
 * 것이다 — 표시를 내린다. 옆에 보이는 브라우저가 더는 없으면 되돌린다. 메뉴나 대화 상자가 판을 잠깐 가린
 * 것은 「보이지 않음」이 아니다 — 그 그룹의 앞 탭이 브라우저인 동안은 서 있는 것이다. */
function releaseAsideWithoutBrowserBeside() {
  if (!browserFoldedAside) return;
  if (!folded.aside) {
    browserFoldedAside = false;
    return;
  }
  if (browserShowsBeside()) return;
  browserFoldedAside = false;
  setPanelFolded("aside", false);
}

const RICH_STAGE_WEIGHT = 1.7;

function preferredStageWeight(node, preferred) {
  if (node.type === "leaf") return node.group === preferred ? RICH_STAGE_WEIGHT : 1;
  return preferredStageWeight(node.first, preferred)
    + preferredStageWeight(node.second, preferred);
}

function stageTreePreferringGroup(node, preferred) {
  if (node.type === "leaf") return node;
  const first = stageTreePreferringGroup(node.first, preferred);
  const second = stageTreePreferringGroup(node.second, preferred);
  if (node.direction !== "horizontal") return { ...node, first, second };
  const firstWeight = preferredStageWeight(node.first, preferred);
  const secondWeight = preferredStageWeight(node.second, preferred);
  const ratio = Math.min(
    1 - STAGE_MIN_RATIO,
    Math.max(STAGE_MIN_RATIO, firstWeight / (firstWeight + secondWeight)),
  );
  return { ...node, ratio, first, second };
}

/* A browser or device mirror needs a viewport, not another terminal-width
 * column. With three or more leaves, give the rich surface roughly 46% of a
 * three-way stage and share the rest fairly. Two-way layouts remain 50/50 and
 * every divider is still draggable afterwards. */
function optimizeRichStageGroup(group) {
  if (group === null || stageGroups().length < 3 || !stageGroups().includes(group)) return false;
  setStageTree(stageTreePreferringGroup(stageTree(), group));
  return true;
}

async function openBrowserTab(
  rawUrl,
  {
    beside = false,
    splitNarrow = false,
    userAgent = null,
    profile = null,
    expectedWorktree = null,
    from = null,
    label: reserved = null,
    focus = true,
    makerSeat = null,
    agentWorkspace = false,
    workspaceRestored = false,
    agentOpen = null,
    popupOf = null,
  } = {},
) {
  // The pop-out runs this same script, but a pane it opened would attach to
  // the MAIN window — a surface it cannot see or close. The backend refuses
  // too; this spares it the knock.
  if (isPopout) return;
  const sourceTab = currentTab();
  const activeOwner = sourceTab?.kind === "term" ? activePaneOf(sourceTab) ?? sourceTab.term : null;
  const suggestedOwner = agentWorkspace && !workspaceRestored && !reserved && activeOwner !== null
    && browserWorkspaceOwnerCandidates({ worktree: sourceTab.worktree }).some((one) => one.value === String(activeOwner))
      ? String(activeOwner) : "";
  const defaultZoom = browserZoomTarget(browserPrefs.default_zoom_level);
  if (defaultZoom === null) {
    showError(t(
      "settings.browser.zoomUnavailable",
      "브라우저 확대 설정을 읽을 수 없습니다.",
    ));
    return;
  }
  // Every open walks the address bar's own ladder (`navigableUrlOf`) — the
  // home-page setting and any caller may say a bare host ("naver.com"), and
  // a raw string handed to the backend was a voyage that never left (live
  // report 2026-08-14: "http 안붙여도 자동으로 붙게" — the configured site
  // never loaded). A word the ladder cannot place becomes the blank page.
  const url = navigableUrlOf(rawUrl ?? (browserPrefs.home_page || "")) ?? BROWSER_BLANK_URL;
  const seat = groupOf(focusedPane)?.el?.getBoundingClientRect() ?? {
    x: 0,
    y: 0,
    width: 800,
    height: 600,
  };
  // 새 탭은 설정에서 고른 기본 프로필을 입는다("활성" 배지의 값). 복원과
  // 재생성은 제 프로필을 그대로 들고 오고(그 길은 expectedWorktree를 든다),
  // 거기엔 손대지 않는다 — 내장 기본 저장소에 있던 탭이 기본 프로필로 옮겨
  // 가면 안 된다. 그래서 명시 profile이 없고, 또 새로 여는 것일 때만 default.
  if (profile === null && expectedWorktree === null && browserDefaultProfileId === null) {
    await refreshBrowserProfiles();
  }
  // A popup was built on its opener's jar, default or not; that is what its tab
  // remembers.
  const jar = popupOf !== null ? (popupOf.profile ?? null)
    : profile ?? (expectedWorktree === null ? browserDefaultProfileId : null);
  // An agent's `zerocode-browser open` names the pane it ran in. The tab
  // belongs to THAT pane's checkout: opened into the focused group it landed
  // in whatever project the person had turned to, on a stage the agent's own
  // project never showed (live report 2026-09-03: "다른 프로젝트를 보고 있는데
  // 그 창에서 브라우저가 열림"). Seated at home, and never focused by the
  // agent's word (`focus: false` from its listener): the stage is the
  // person's, in the agent's project as much as in any other.
  const home = from !== null ? (tabOfTerm(from)?.worktree ?? null) : (popupOf?.worktree ?? null);
  const away = home !== null && home !== activeWorktreePath;
  let label;
  try {
    label = await invoke("open_browser_pane", {
      url,
      x: seat.x,
      y: seat.y + BROWSER_TOOLBAR_GUESS,
      width: Math.max(seat.width, 1),
      height: Math.max(seat.height - BROWSER_TOOLBAR_GUESS, 1),
      // 판의 독자(user agent)와 프로필(쿠키 단지)은 생성 시에만 정해진다
      // (wry) — 에뮬레이터 문과 프로필 문만 넘긴다.
      ...(userAgent ? { userAgent } : {}),
      ...(jar ? { profile: jar } : {}),
      // An agent's `open` reserved its label at the bridge and answered it
      // before this open ran; the backend accepts exactly that reservation.
      ...(reserved ? { label: reserved } : {}),
      ...(agentWorkspace ? { agentWorkspace: true } : {}),
      ...(agentWorkspace && workspaceRestored ? { workspaceRestored: true } : {}),
    });
  } catch (error) {
    if (reserved !== null) browserEarly.delete(reserved);
    // A popup whose page closed it again before its tab stood has nothing to say.
    if (popupOf === null) showError(String(error));
    return;
  }
  if (reserved !== null && label !== reserved) {
    showError(t("browser.workspace.openError", "요청한 작업 브라우저를 확인할 수 없습니다."));
    return;
  }
  if (expectedWorktree !== null && activeWorktreePath !== expectedWorktree) {
    browserEarly.delete(label);
    await discardBrowserOpen(label, agentWorkspace, agentOpen?.closeRevision);
    return;
  }
  try {
    // The pane stays hidden until `openTab` paints it, so a new or restored
    // tab cannot flash at 100% before taking the configured default.
    if (!agentWorkspace) await invoke("browser_zoom", { label, scale: defaultZoom.scale });
  } catch (error) {
    browserEarly.delete(label);
    await discardBrowserOpen(label, agentWorkspace, agentOpen?.closeRevision);
    if (popupOf === null) showError(String(error));
    return;
  }
  if (expectedWorktree !== null && activeWorktreePath !== expectedWorktree) {
    browserEarly.delete(label);
    await discardBrowserOpen(label, agentWorkspace, agentOpen?.closeRevision);
    return;
  }
  let closeError = false;
  let closeRevision = null;
  if (agentOpen?.closeRevision != null) {
    closeRevision = agentOpen.closeRevision;
    if (await confirmAgentBrowserClose(label, closeRevision)) {
      browserEarly.delete(label);
      return;
    }
    closeError = true;
  }
  // Its page closed it while the open was in flight: there is no pane to give a
  // tab to, and the backend has already cleaned up after it.
  if (browserEarly.get(label)?.closed) {
    browserEarly.delete(label);
    return;
  }
  // `beside` is a door's word, never a restore's: a restored session or a popup
  // replays MANY opens, and each splitting the stage would shatter it. It stands
  // beside where there is room (`standBesideWithRoom`); `splitNarrow` is the
  // palette's own 「옆에 분할」, the person's hand, which divides a narrow group too.
  // `makerSeat` is an artifact's maker pane (t-11958): `split` stands beside that
  // pane's group the way an agent's own open does (a right neighbour is reused,
  // only a rightmost group is divided), and otherwise the page is a tab of that
  // pane's own group — the caller's answer for a pane too narrow to divide.
  const shownBefore = browserShowsBeside();
  const splitSeat = makerSeat !== null && makerSeat.split ? standBeside(makerSeat.group) : null;
  const stood = makerSeat !== null
    ? (splitSeat ?? makerSeat.group)
    : beside && !away ? (splitNarrow ? standBesideFocused() : standBesideWithRoom(focusedPane)) : null;
  if (stood !== null && (makerSeat === null || splitSeat !== null)) optimizeRichStageGroup(stood);
  openTab({
    id: "browser:" + label,
    kind: "browser",
    label,
    url,
    pageTitle: null,
    loading: true,
    zoomLevel: defaultZoom.level,
    zoom: defaultZoom.scale,
    ...(agentWorkspace ? {
      agentWorkspace: true, workspace: null, workspaceViewing: false, workspaceOwnerChoice: suggestedOwner,
      workspaceCloseError: closeError ? "failed" : null,
    } : {}),
    ...(expectedWorktree === null ? {} : { worktree: expectedWorktree }),
    ...(home === null ? {} : { worktree: home }),
    // 독자·프로필은 생성 시에만 정해지니(wry) 탭이 평생 기억한다 — 복원
    // 기록과 재생성 문이 이 표시를 읽는다(1-g25·1-g26).
    ...(userAgent ? { reader: userAgent } : {}),
    ...(jar ? { profile: jar } : {}),
    ...(stood === null ? (popupOf?.pane == null ? {} : { pane: popupOf.pane }) : { pane: stood }),
  }, { focus: focus && !away });
  if (agentWorkspace) {
    const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
    if (tab) void refreshBrowserWorkspace(tab);
  }
  // 옆 그룹의 앞 탭으로 선 브라우저만 오른쪽 열을 접는다 — 이웃 그룹의 뒤 탭으로 합류한 것은 보이지 않는다.
  if (stood !== null && (makerSeat === null || splitSeat !== null) && activeTabIn(stood)?.id === "browser:" + label) {
    foldAsideForBrowserBeside(shownBefore);
  }
  if (closeError && agentOpen?.closeRevision !== closeRevision) {
    void closeAgentBrowserTab({ label, revision: agentOpen.closeRevision });
  }
  if (stood !== null) persistStageLayouts();
  rememberBrowserOpenTabs();
  // What the page said while the open was still in flight.
  const early = browserEarly.get(label);
  browserEarly.delete(label);
  if (early) {
    const held = tabs.find((one) => one.id === "browser:" + label);
    if (held) {
      if (early.nav) {
        applyBrowserNavigation(held, early.nav);
      }
      if (early.title !== undefined) held.pageTitle = early.title;
      renderTabs();
      if (stillShowing(held)) paintBrowserView(held);
    }
  }
  // Orca's `focusAddressBar: true`, and only for the tab a PERSON opened —
  // a popup's tab arrives with an address already meant.
  if (rawUrl === undefined && !agentWorkspace && focus && !away) {
    const tab = tabs.find((one) => one.id === "browser:" + label);
    if (tab) docHost(tab.pane, "browser").querySelector(".browser-address")?.focus();
  }
  // The label, so a caller that has more to say about the tab (the artifact
  // page's header strip, t-3233) can find it on the strip. Truthy, as the
  // `true` it replaced was.
  return label;
}

/* 브라우저를 여는 두 자리(옆에 분할 / 단일 탭) 중 마지막 선택 — 다음 + 팔레트의
 * 기본값, 곧 먼저 서는 행이 된다. 찢어지거나 닫힌 저장소는 기록이 없는 것과
 * 같다(floatTriggerLoad의 태도). */
const BROWSER_PLACEMENT_KEY = "zerocode.browser-open-placement.v1";

function lastBrowserPlacement() {
  try {
    return localStorage.getItem(BROWSER_PLACEMENT_KEY) === "single" ? "single" : "split";
  } catch {
    return "split";
  }
}

function rememberBrowserPlacement(choice) {
  try {
    localStorage.setItem(BROWSER_PLACEMENT_KEY, choice);
  } catch {
    // 저장 못 하는 저장소에서는 기본값이 계속 "옆에 분할"일 뿐이다.
  }
}

/* 사람이 팔레트에서 「옆에 분할」을 고른 적이 있는가. `lastBrowserPlacement`의 "split"은 기록이 없을 때의 기본값이기도
 * 하다 — 고른 분할만 사람의 손이라 좁은 판도 나눈다. 고른 적이 없으면 그 「옆」은 아무도 청하지 않은 것이다. */
function browserSplitWasChosen() {
  try {
    return localStorage.getItem(BROWSER_PLACEMENT_KEY) === "split";
  } catch {
    return false;
  }
}

/* Failed navigation is already a backend fact (`dead`, with a generation
 * guard). Keep the recovery UI on screen while a hidden native pane retries,
 * so a refused origin cannot flash white between attempts. */
const BROWSER_RETRY_POLICY = Object.freeze({ firstMs: 1000, maxMs: 30_000, factor: 2 });

function cancelBrowserRetry(tab) {
  if (tab.retryTimer != null) clearTimeout(tab.retryTimer);
  tab.retryTimer = null;
}

function markBrowserFailure(tab) {
  if (tab.navFailure?.url !== tab.url) {
    tab.navFailure = { url: tab.url, attempts: 0, paused: tab.navigationStopped === true };
  }
}

function browserRetryDelay(tab) {
  const attempts = tab.navFailure?.attempts ?? 0;
  return Math.min(BROWSER_RETRY_POLICY.maxMs,
    BROWSER_RETRY_POLICY.firstMs * BROWSER_RETRY_POLICY.factor ** attempts);
}

function scheduleBrowserRetry(tab) {
  if (!tab.navFailure || tab.navFailure.paused || tab.loading || tab.retryTimer != null) return;
  const failure = tab.navFailure;
  tab.retryTimer = setTimeout(() => {
    tab.retryTimer = null;
    if (!tabs.includes(tab) || tab.navFailure !== failure || document.hidden || !stillShowing(tab) || browserCovered()) return;
    void retryBrowserFailure(tab);
  }, browserRetryDelay(tab));
}

async function retryBrowserFailure(tab, { manual = false } = {}) {
  if (!browserWorkspaceCanControl(tab)) return;
  const failure = tab.navFailure;
  if (!failure || tab.loading || !tabs.includes(tab)) return;
  cancelBrowserRetry(tab);
  if (manual) { failure.attempts = 0; failure.paused = false; tab.navigationStopped = false; }
  failure.attempts += 1;
  tab.loading = true;
  if (stillShowing(tab)) paintBrowserView(tab);
  try {
    await invoke("browser_navigate", browserWorkspaceArgs(tab, { url: failure.url }));
  } catch {
    if (tab.navFailure !== failure || !tabs.includes(tab)) return;
    tab.loading = false;
    if (stillShowing(tab)) paintBrowserView(tab);
    else syncBrowserPanes();
  }
}

function paintBrowserFailure(host, tab) {
  const box = host.querySelector(".browser-failure");
  box.hidden = !tab.navFailure;
  if (!tab.navFailure) return;
  writeTextContent(box.querySelector(".browser-failure-title"), t("browser.failure.title", "페이지에 연결하지 못했습니다"));
  writeTextContent(box.querySelector(".browser-failure-url"), tab.navFailure.url);
  writeTextContent(box.querySelector(".browser-failure-copy"), tab.loading
    ? t("browser.failure.retrying", "다시 연결하는 중입니다…")
    : tab.navFailure.paused ? t("browser.failure.paused", "주소와 서버 상태를 확인한 뒤 다시 시도해 주세요.")
      : t("browser.failure.next", "{{seconds}}초 간격으로 다시 연결합니다.", { seconds: browserRetryDelay(tab) / 1000 }));
  const retry = box.querySelector(".browser-failure-retry");
  retry.textContent = t("browser.failure.retry", "다시 시도");
  retry.disabled = tab.loading === true;
  const auto = box.querySelector(".browser-failure-auto");
  auto.textContent = tab.navFailure.paused
    ? t("browser.failure.resume", "자동 재시도 켜기") : t("browser.failure.pause", "자동 재시도 중지");
}

function applyBrowserNavigation(tab, said) {
  // A delayed old failure cannot replace a newer address the person entered.
  if ((said.state === "dead" || said.state === "failed") && tab.url && tab.url !== said.url) return;
  tab.url = said.url;
  tab.loading = said.state === "started";
  if (said.state === "dead" || said.state === "failed") markBrowserFailure(tab);
  else if (said.state === "finished" || tab.navFailure?.url !== said.url) {
    cancelBrowserRetry(tab);
    tab.navFailure = null;
  }
}

listen("browser:nav", (event) => {
  if (isPopout) return;
  const said = event.payload;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === said.label);
  if (!tab) {
    browserEarly.set(said.label, { ...browserEarly.get(said.label), nav: said });
    return;
  }
  // Only a Started spins. `finished` is the page's word; `dead` is the
  // backend clock's — a Started with no Finished for NAV_DEAD_AFTER_SECS
  // (wry never reports a failed provisional navigation, and a dead dev
  // server's tab span forever, 2026-09-07). Either one stops the wheel.
  applyBrowserNavigation(tab, said);
  // 문서가 떠나면 그 문서의 채움 띠도 간다; 새 문서가 다 뜨면 한 번 묻는다.
  if (said.state === "started") tab.fillOffer = null;
  else if (said.state === "finished") void offerSavedAddresses(tab, said.url);
  // 아티팩트 미리보기 탭이 링크·뒤로 가기로 제 아티팩트를 떠나면 남는 탭이 된다(t-55370).
  keepGlanceLeaving(tab);
  // 아티팩트 페이지의 여는 시계가 첫 그림을 듣는다(t-59665 ⑤·⑧).
  if (tab.artifact) noteArtifactPageNav(tab, said);
  if (!tab.loading) rememberBrowserOpenTabs();
  renderTabs();
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
});

/* 한 프로필의 주입이 끝났다 — 설정 카드의 「적용 대기」와 「N개 적용」이
 * 그 자리에서 바뀌도록 목록을 다시 읽는다. */
listen("browser:cookie-import-applied", () => {
  if (isPopout) return;
  void refreshBrowserProfiles().then(paintBrowserProfiles);
});

listen("browser:cookie-import-error", (event) => {
  const said = event.payload;
  if (isPopout || typeof said?.message !== "string") return;
  showError(Number.isInteger(said.applied)
    ? t(
      "browser.cookieApplyIncomplete",
      "가져온 쿠키 {{applied}}개를 적용했습니다. {{refused}}개는 Chromium이 받지 않았고 {{retained}}개는 다음에 다시 시도합니다. 받지 않은 쿠키의 이름은 창 로그에 적었습니다.",
      { applied: said.applied, refused: said.refused, retained: said.retained },
    )
    : said.message);
});

listen("browser:title", (event) => {
  if (isPopout) return;
  const said = event.payload;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === said.label);
  if (!tab) {
    browserEarly.set(said.label, { ...browserEarly.get(said.label), title: said.title });
    return;
  }
  tab.pageTitle = said.title;
  recordBrowserVisit(tab.url, said.title);
  renderTabs();
});

/* 탭마다 최근 다운로드 셋 — started가 예약한 경로를 들고, macOS의 빈
 * finished 경로는 그 예약을 그대로 쓴다(백엔드 BrowserDownload 주석). */
const browserDownloads = new Map();

listen("browser:download", (event) => {
  if (isPopout) return;
  const said = event.payload;
  const rows = browserDownloads.get(said.label) ?? [];
  const add = (held, row) => {
    held.unshift(row);
    if (held.length > 3) held.length = 3;
  };
  let row;
  if (said.state === "started") {
    row = { url: said.url, file: said.file, path: said.path, state: "started", also: said.also ?? null };
    add(rows, row);
    // The empty tab of a link that turned out to be a file shows the same row.
    if (row.also) {
      const there = browserDownloads.get(row.also) ?? [];
      add(there, row);
      browserDownloads.set(row.also, there);
    }
  } else {
    row = rows.find((one) => one.url === said.url && one.state === "started");
    if (row) {
      row.state = said.state;
      if (said.path) row.path = said.path;
    } else if (said.state === "failed" && said.file) {
      // It failed before it began, so no `started` made the row.
      row = { url: said.url, file: said.file, path: said.path, state: "failed", also: said.also ?? null };
      add(rows, row);
    }
  }
  browserDownloads.set(said.label, rows);
  const tabOf = (label) => tabs.find((one) => one.kind === "browser" && one.label === label);
  const home = tabOf(said.label);
  // The tab that was to keep this row was closed while the file came, and the
  // empty tab is closing too. The result still has to reach the person.
  if (!home && row?.also && said.state !== "started") {
    const words = said.state === "finished"
      ? t("browser.dl.done", "다운로드 완료")
      : t("browser.dl.failed", "다운로드 실패");
    toast(`${row.file} — ${words}`, said.state === "finished" ? "done" : "halt");
  }
  if (!home && !rows.some((one) => one.state === "started")) browserDownloads.delete(said.label);
  for (const tab of [home, row?.also ? tabOf(row.also) : null]) {
    if (tab && stillShowing(tab)) paintBrowserView(tab);
  }
});

/* 마크업의 키(실측 useMarkupKeyboardShortcuts): Escape는 진행 중 텍스트를
 * 먼저 물리고 그 다음에 편집기를 닫는다; ⌘Z/⇧⌘Z는 undo/redo. 캡처 단계 —
 * 창의 전역 Escape 사다리보다 먼저 서야 이 겹의 키가 된다(주소창 선례). */
window.addEventListener(
  "keydown",
  (event) => {
    const tab = currentTab?.();
    const held = tab?.marking;
    if (!held) return;
    if (event.key === "Escape") {
      if (event.target.closest?.(".browser-markup-text")) return;
      event.preventDefault();
      event.stopPropagation();
      closeBrowserMarkup(tab);
      return;
    }
    const primary = navigator.platform?.includes("Mac") ? event.metaKey : event.ctrlKey;
    if (primary && event.key.toLowerCase() === "z") {
      const typing = event.target instanceof HTMLElement &&
        (event.target.tagName === "INPUT" || event.target.tagName === "TEXTAREA");
      if (typing) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.shiftKey) markupRedo(held);
      else markupUndo(held);
      held.layerDirty = true;
      markupRepaint(held);
    }
  },
  true,
);

/* A page's request for a new window that has no window to land in walks THE SAME
 * PANE: CEF's on_open_urlfrom_tab, and window.open on the webview engines, which
 * refuse the window. The live report of 2026-08-14 ("링크가 그 브라우저에서
 * 이동되야함") set this for every link.
 *
 * CEF's `on_before_popup` no longer comes here (t-90671, decided 2026-11-03): it
 * lets CEF build the window, and `browser:popup-open` gives that window a tab, so
 * `<a target=_blank>` on CEF opens a new tab and no longer keeps that report's
 * behaviour. A link, window.open and a form's target=_blank POST reach that hook
 * with the same disposition (measured, fixtures/chromium-popup), so the link cannot
 * be told apart, and telling it apart would need a script in the page. */
listen("browser:popup", (event) => {
  if (isPopout) return;
  const said = event.payload;
  if (typeof said?.label !== "string" || typeof said.url !== "string") return;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === said.label);
  if (!tab || !browserWorkspaceCanControl(tab)) return;
  if (tab.agentWorkspace && (!Number.isSafeInteger(said.revision) || said.revision !== tab.workspace?.revision)) return;
  submitBrowserAddress(tab, said.url);
});

/* A popup CEF built for the person's tab. The pane stands hidden already, with
 * the page's opener and any POST alive inside it, and this gives it a tab beside
 * the page that asked. A popup this refuses is never claimed, and the backend
 * closes it. */
listen("browser:popup-open", (event) => {
  if (isPopout) return;
  const said = event.payload;
  const label = agentPaneLabel(said?.label);
  if (label === null || typeof said.url !== "string" || browserWorkspaceOpening.has(label)
    || tabs.some((one) => one.kind === "browser" && one.label === label)) return;
  const opener = tabs.find((one) => one.kind === "browser" && one.label === said.opener);
  if (opener?.agentWorkspace && (!Number.isSafeInteger(said.revision) || said.revision !== opener.workspace?.revision)) return;
  void openBrowserTab(said.url, {
    label,
    focus: !opener || stillShowing(opener),
    userAgent: said.reader ?? null,
    popupOf: { profile: said.profile, worktree: opener?.worktree ?? null, pane: opener?.pane ?? null },
  });
});

/* A page closed its own window. The native pane is gone already, so the tab goes
 * without asking the backend to close anything. */
listen("browser:page-closed", (event) => {
  if (isPopout) return;
  const label = agentPaneLabel(event.payload?.label);
  if (label === null) return;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (!tab) {
    // Its tab may be on the way, in `openBrowserTab`, which looks here before it
    // stands one.
    browserEarly.set(label, { ...browserEarly.get(label), closed: true });
    return;
  }
  // A file still coming keeps its row, so its result can still say itself (review t-90961 P3-1).
  if (!(browserDownloads.get(label) ?? []).some((row) => row.state === "started")) browserDownloads.delete(label);
  dropTab(tab.id, { closed: true, nativeClosed: true });
  renderTabs();
  updateStage();
  syncBrowserPanes();
});

/* A label an agent's event names, or null: only a pane's own name shape
 * (`browser-N`) is passed on to a road that would look it up. */
const agentPaneLabel = (label) =>
  (typeof label === "string" && /^browser-\d+$/.test(label) ? label : null);

/* An agent asked for a tab (`zerocode-browser open`, 1-g4). The same door a
 * popup walks: the URL was validated at the bridge AND will be validated
 * again by the open — two doors, because the emit crosses a trust boundary.
 * The label rode along: the bridge reserved it and already answered it to
 * the agent, so this open claims that reservation rather than minting.
 *
 * Opened onto the strip, never onto the stage. The agent reads, clicks and
 * navigates by label and needs no seat in front of the person; taking one
 * hid whatever the person was reading and unwatched its terminals, so an
 * agent researching in seven tabs flickered the person's panes seven times
 * (2026-09-17 00:29–00:33: watch [2, 9] → [] in the second of every open). */
listen("browser:agent-open", (event) => {
  if (isPopout) return;
  const label = agentPaneLabel(event.payload?.label);
  if (label === null || typeof event.payload?.url !== "string"
    || browserWorkspaceOpening.has(label) || tabs.some((one) => one.kind === "browser" && one.label === label)) return;
  const opening = { closeRevision: null };
  browserWorkspaceOpening.set(label, opening);
  void openBrowserTab(event.payload.url, {
    from: event.payload.term ?? null,
    label,
    focus: false,
    agentWorkspace: true,
    agentOpen: opening,
    ...(event.payload.popup === true ? {
      userAgent: event.payload.reader ?? null,
      popupOf: { profile: event.payload.profile },
    } : {}),
  }).finally(() => {
    if (browserWorkspaceOpening.get(label) === opening) browserWorkspaceOpening.delete(label);
  });
});

listen("browser:workspace", (event) => {
  if (isPopout) return;
  const said = event.payload;
  const label = agentPaneLabel(said?.label);
  if (label === null) return;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (!tab) return;
  const wasManaged = tab.agentWorkspace === true;
  applyBrowserWorkspaceState(tab, said);
  if (!wasManaged && tab.agentWorkspace) rememberBrowserOpenTabs();
  paintBrowserWorkspaceTab(tab);
});

listen("browser:agent-close", (event) => {
  if (isPopout) return;
  return closeAgentBrowserTab(event.payload);
});

/* An agent asked for a viewport (`zerocode-browser viewport`): a preset id
 * or `WxH` as the gear menu would have set it, null for the default seat.
 * The same road the menu walks — `tab.viewport`, then the placement sync. */
listen("browser:agent-viewport", (event) => {
  if (isPopout) return;
  const label = agentPaneLabel(event.payload?.label);
  if (label === null) return;
  const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
  if (!tab) return;
  const asked = event.payload?.viewport;
  const known = typeof asked === "string"
    && (BROWSER_VIEWPORT_PRESETS.some((one) => one.id === asked) || customViewportOf(asked) !== null);
  tab.viewport = known ? asked : null;
  rememberBrowserOpenTabs();
  if (stillShowing(tab)) paintBrowserView(tab);
  else syncBrowserPanes();
});

/* The overlays' own doors stay untouched: watching the `hidden` attribute on
 * every scrim, the full-page views and the float is what keeps this feature
 * from owning a hook in every dialog. */
const browserOverlayWatch = new MutationObserver(() => syncBrowserPanes());
for (const shade of browserShades) {
  browserOverlayWatch.observe(shade, { attributes: true, attributeFilter: ["hidden"] });
}
for (const page of ["space-view", "settings-view", "auto-view"]) {
  const held = el(page);
  if (held) browserOverlayWatch.observe(held, { attributes: true, attributeFilter: ["hidden"] });
}
// The send picker and the `+` palette duck the pane too (live report
// 2026-08-14): watched the same way so the pane bows the instant one opens
// over it.
// 컨텍스트·기어 메뉴(1-g13/1-g19)도 판 위에 뜨는 DOM — 닫힘을 지켜보는
// 자가 없으면 메뉴가 물러나도 판이 영영 엎드려 있다(1-g19의 하네스가 이
// 구멍을 실측으로 잡았다: 메뉴로 프리셋을 고른 순간의 sync가 "가려짐"을
// 보고 hidden을 놓은 뒤, 아무도 다시 세우지 않았다).
// `el("sidebar-menu")`로 직접: 이 등록은 선언 순서상 `sidebarMenu` 상수보다
// 먼저 달리고, TDZ는 관찰자를 세우기도 전에 창을 눕힌다.
for (const float of [notePop, tabCreatePop, profilePop, cookieImportPop, el("sidebar-menu")]) {
  if (float) browserOverlayWatch.observe(float, { attributes: true, attributeFilter: ["hidden"] });
}
browserOverlayWatch.observe(termFloat, { attributes: true, attributeFilter: ["hidden"] });
window.addEventListener("resize", () => syncBrowserPanes());
// 창이 가려지거나 돌아오면 판의 「보임」이 바뀐다 — 아티팩트 페이지의 여는 시계가 그것을 센다(t-59665 ⑧).
document.addEventListener("visibilitychange", () => syncBrowserPanes());

/* A pointer landing in this DOM is a claim on the keyboard. The native pane
 * never forwards its clicks here, so any pointer that DOES arrive means the
 * person left the page — and macOS does not always move first responder off
 * a child webview on its own (live report 2026-08-14: typing ran into NAVER
 * while the terminal looked focused). Asked only while a browser pane
 * exists; one knock per pointer-down is cheap. */
document.addEventListener(
  "pointerdown",
  () => {
    if (
      tabs.some(
        (tab) =>
          tab.kind === "browser" &&
          tab.worktree === activeWorktreePath &&
          activeTabIn(tab.pane)?.id === tab.id,
      )
    ) {
      void invoke("focus_main").catch(() => {});
    }
  },
  true,
);

/* And the pointer decides which GROUP holds the keyboard, the way it already
 * decides which pane inside a tab is active. The strip was the only road that
 * moved `focusedPane`, so on a split stage typing followed a click on a
 * pane's TOP edge and nothing else (live report 2026-08-14: "창을 정확하게
 * 찍어야 인식됨"). Delegated from the stage: whichever group's element the
 * pointer went down in is the focused one. */
stage.addEventListener(
  "pointerdown",
  (event) => {
    for (const group of stageGroups()) {
      if (groups.get(group)?.el?.contains(event.target)) {
        focusedPane = group;
        // And the group's front tab becomes THE active tab — keystrokes
        // route by `activeTabId`, so a focus that moved without it left
        // typing running at the other pane (live report 2026-08-14: only
        // the header worked).
        const front = activeTabIn(group);
        if (front && front.id !== activeTabId) setActiveTab(front.id);
        return;
      }
    }
  },
  true,
);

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
      run: () => {
        setSettingsOpen(true);
        showSettingsPane("agents");
      },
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
  // ＋ 곁 몇 px의 빗나간 재누름은 바깥이 아니다 (여섯 번째 실종, 일지의
  // `dismiss@div#tabstrip.tabstrip`). 드래그 가드와 같은 슬하(GRIP_MISS_SLOP)를
  // dismiss 판정에도 준다 — 판은 서 있고, 그 클릭은 아무것도 아니게 된다.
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
  const slot = event.target.closest?.("[data-term]");
  const tab = currentTab();
  if (!slot || tab?.kind !== "term") return;
  event.preventDefault();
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
