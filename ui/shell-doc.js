/* ---- the document surfaces ---- */

/* Every tab kind that `docHost` builds a view for, which is every kind except
 * the two painted from their own processes (`term` and `lane`).
 *
 * Named once because two places walk it — the host builder and the stage's
 * hide-everything pass — and the second of those used to carry its own list.
 * A view missing from that list is never told to hide, so it stays on screen
 * with nothing addressing it. */
/* 스테이지가 그릴 수 있는 문서 표면 전부 — 한 항목에 한 종류.
 *
 * 예전에는 같은 사실이 세 군데에 흩어져 적혀 있었다: 종류의 목록,
 * 템플릿을 마크업에서 찾을지 여기서 지을지, 그리고 누가 그리는지. 셋을
 * 손으로 맞춰야 하는 한 새 표면은 언제나 어느 하나에서 빠지고, 증상은 둘
 * 중 하나다 — 숨으라는 말을 듣지 못해 탭이 떠난 뒤에도 남는 판(보드가
 * 그랬다), 아니면 보이라는 말을 듣지 못해 새카맣게 열리는 판.
 *
 * 후자가 `worker`였다. 판은 지어졌고 `hidden`으로 태어났는데 이 목록에
 * 없어서 `updateStage`의 표면 순회가 한 번도 그것을 집어 들지 않았다 —
 * 즉 열리기는 하나 절대 보이지 않는 판. "코덱스 창이 안 보임", "아직도
 * 안 보이는데", 그리고 헬퍼 행을 눌렀을 때의 검은 화면이 전부 한 뿌리의
 * 같은 증상이었고, 그때마다 고친 것은 탭을 앞에 여는 일이었지 판을 보이게
 * 하는 일이 아니었다.
 *
 * `build` 마크업이 아니라 이 창이 짓는 표면(index.html은 다른 세션의 것).
 *        없으면 `<kind>-view`를 마크업에서 손으로 집어 온다.
 * `paint` `paintDoc`이 부를 화가. 없는 종류는 자기 이벤트로 그린다 —
 *         보관함이 그렇다(목록이 도착할 때 스스로 그린다).
 * `wire`  템플릿이 처음 지어질 때 한 번 거는 배선. */
/* ---- 토큰 사용량 화면 (P1 사용량 ⑧) --------------------------------------
 *
 * 요금 게이지는 "얼마나 남았나"를 답한다. 이 화면은 다른 질문에 답한다 —
 * "어디로 갔나". 아무도 그 숫자를 보고하지 않으므로 벤더가 남긴 전사에서
 * 직접 세며(`claude_token_usage`), 세는 일의 어려움은 백엔드가 이미 짊어졌다
 * (같은 메시지가 여러 번 내려앉아 순진한 합계의 45.3%가 중복이었다).
 *
 * 금액은 **추정치**다. 구독은 토큰당 청구가 아니므로 이 숫자는 "같은 일을
 * API로 했다면" 이고, 화면이 그렇게 말한다(Orca도 자기 숫자에 같은 주장을
 * 단다 — `ClaudeUsagePane.tsx:224`). */
/* 이 화면이 셀 줄 아는 장부들, 그리고 각자의 낱말.
 *
 * 이름은 상태 바의 USAGE_PROVIDERS와 같은 관용 — 고유명사라 번역표를 타지
 * 않는다. 그 아래가 이 표의 값어치다: 두 벤더가 같은 것을 다른 낱말로 세고
 * (claude는 메시지, codex는 턴), 캐시를 다른 자리에 싣는다 — claude의 캐시
 * 읽기는 입력과 나란한 제 항목이고, codex의 캐시 입력은 입력의 부분집합이다.
 * 그래서 같은 카드가 두 벤더에서 다른 산수여야 한다. 화가를 둘로 나누는 대신
 * 이 표가 다름을 갖는다 — 갈라진 화가는 한쪽에만 들어가는 고침을 부른다. */
const TOKEN_PROVIDERS = [
  {
    id: "claude",
    name: "Claude",
    command: "claude_token_usage",
    /* 한 줄의 공통 모양. 벤더의 낱말을 여기서 한 번만 옮긴다. */
    day: (row) => ({
      date: row.date,
      model: row.model,
      project: row.project,
      label: row.label ?? null,
      ours: row.ours === true,
      turns: row.messages ?? 0,
      cold: row.zero_cache_read ?? 0,
      input: row.input ?? 0,
      output: row.output ?? 0,
      cacheRead: row.cache_read ?? 0,
      cacheWrite: row.cache_create ?? 0,
      reasoning: 0,
      cost: row.cost_usd ?? null,
      unpricedRequests: row.unpriced_requests ?? 0,
    }),
    session: (row) => ({
      session: row.session,
      at: row.last_at,
      date: row.last_date,
      model: row.model ?? null,
      branch: row.branch ?? null,
      label: row.label ?? null,
      places: row.places ?? 0,
      oursLabel: row.ours_label ?? null,
      oursPlaces: row.ours_places ?? 0,
      ours: row.ours === true,
      turns: row.messages ?? 0,
      oursTurns: row.ours_messages ?? 0,
      tokens: tokenBuckets(row.tokens),
      oursTokens: tokenBuckets(row.ours_tokens),
      cost: row.cost_usd ?? null,
      unpricedRequests: row.unpriced_requests ?? 0,
      oursCost: row.ours_cost_usd ?? null,
      oursUnpricedRequests: row.ours_unpriced_requests ?? 0,
    }),
    /* 캐시 재사용률 — 읽어 온 몫이 "새로 보냈을 입력 + 읽어 온 몫"에서
     * 차지하는 비율(Orca ClaudeUsagePane.tsx:234의 그 식). */
    reuse: (sum) =>
      sum.input + sum.cacheRead > 0 ? sum.cacheRead / (sum.input + sum.cacheRead) : null,
    /* 막대 한 칸을 이루는 조각들. 서로 겹치지 않는 넷이라 그대로 쌓는다. */
    segments: (day) => [
      { key: "input", word: t("tokens.input", "입력"), value: day.input },
      { key: "output", word: t("tokens.output", "출력"), value: day.output },
      { key: "cache-read", word: t("tokens.cacheRead", "캐시 읽기"), value: day.cacheRead },
      { key: "cache-write", word: t("tokens.cacheWrite", "캐시 쓰기"), value: day.cacheWrite },
    ],
    /* 표의 숫자 열 — 모델별·위치별·날짜별이 같은 다섯 칸을 쓴다. */
    columns: () => [
      { word: t("tokens.input", "입력"), of: (row) => tokenCount(row.input) },
      { word: t("tokens.output", "출력"), of: (row) => tokenCount(row.output) },
      { word: t("tokens.cacheRead", "캐시 읽기"), of: (row) => tokenCount(row.cacheRead) },
      { word: t("tokens.cacheWrite", "캐시 쓰기"), of: (row) => tokenCount(row.cacheWrite) },
      { word: t("tokens.cost", "비용"), of: (row) => tokenUsageCost(row) },
    ],
    countWord: () => t("tokens.messageCount", "메시지"),
    /* 최근 대화 표에서 낱말로 서는 열이 하나 더 있다 — 브랜치. */
    recentWords: 1,
    /* 최근 대화 표의 열. claude만 브랜치를 안다 — 롤아웃은 브랜치를 적지 않는다. */
    recent: (mine) => [
      { word: t("tokens.branch", "브랜치"), of: (one) => one.branch ?? "—" },
      { word: t("tokens.messageCount", "메시지"), of: (one) => tokenCount(tokenSide(one, mine).turns) },
      { word: t("tokens.input", "입력"), of: (one) => tokenShort(tokenSide(one, mine).input) },
      { word: t("tokens.output", "출력"), of: (one) => tokenShort(tokenSide(one, mine).output) },
      {
        word: t("tokens.cache", "캐시"),
        of: (one) => tokenShort(tokenSide(one, mine).cacheRead + tokenSide(one, mine).cacheWrite),
      },
      { word: t("tokens.cost", "비용"), of: (one) => tokenUsageCost(tokenSide(one, mine)) },
    ],
    /* 이 판이 세우는 카드 여덟 장, Orca의 순서 그대로. */
    cards: (slice) => [
      { glyph: "upload", word: t("tokens.inputTokens", "입력 토큰"), said: tokenShort(slice.sum.input) },
      { glyph: "download", word: t("tokens.outputTokens", "출력 토큰"), said: tokenShort(slice.sum.output) },
      { glyph: "ft-database", word: t("tokens.cacheRead", "캐시 읽기"), said: tokenShort(slice.sum.cacheRead) },
      { glyph: "hard-drive", word: t("tokens.cacheWrite", "캐시 쓰기"), said: tokenShort(slice.sum.cacheWrite) },
      { glyph: "orbit", word: t("tokens.cacheReuse", "캐시 재사용률"), said: tokenPercent(slice.reuse) },
      { glyph: "circle-dashed", word: t("tokens.coldMessages", "캐시 미사용 메시지"), said: tokenPercent(slice.cold) },
      {
        glyph: "columns",
        word: t("tokens.sessionsMessages", "대화 / 메시지"),
        said: `${tokenCount(slice.sessions.length)} / ${tokenCount(slice.sum.turns)}`,
      },
      { glyph: "book", word: t("tokens.estimatedCost", "추정 비용"), said: tokenUsageCost(slice.sum) },
    ],
    /* 카드 밑 한 줄 — 재사용률이 무엇의 비율인지. 백틱은 쓰지 않는다
     * (no_user_facing_string_is_written_in_markdown). */
    note: () => t("tokens.cacheReuseNote", "캐시 재사용률은 캐시 읽기 ÷ (입력 + 캐시 읽기)로 셈합니다"),
    counted: (held) =>
      t("tokens.counted", "파일 {{files}}개에서 기록 {{records}}개를 읽어 고유 {{messages}}개", {
        files: tokenCount(held.files),
        records: tokenCount(held.records),
        messages: tokenCount(held.messages),
      }),
    undated: (count) => t("tokens.undated", "날짜가 없어 빠진 메시지 {{count}}개", { count }),
    /* 이 장부가 아예 비었는가 — 구간·범위 이전의 물음이다. */
    bare: (held) => !held || (held.records ?? 0) === 0,
  },
  {
    id: "codex",
    name: "Codex",
    command: "codex_token_usage",
    day: (row) => ({
      date: row.date,
      model: row.model,
      project: row.project,
      label: row.label ?? null,
      ours: row.ours === true,
      turns: row.turns ?? 0,
      cold: row.zero_cached_input ?? 0,
      input: row.input ?? 0,
      output: row.output ?? 0,
      // Codex의 캐시는 입력의 부분집합이다 — 쌓을 때 빼야 하는 몫.
      cacheRead: row.cached_input ?? 0,
      cacheWrite: 0,
      reasoning: row.reasoning_output ?? 0,
      cost: row.cost_usd ?? null,
      unpricedRequests: row.unpriced_requests ?? 0,
    }),
    session: (row) => ({
      session: row.session,
      at: row.last_at,
      date: row.last_date,
      model: row.model ?? null,
      branch: null,
      label: row.label ?? null,
      places: row.places ?? 0,
      oursLabel: row.ours_label ?? null,
      oursPlaces: row.ours_places ?? 0,
      ours: row.ours === true,
      turns: row.turns ?? 0,
      oursTurns: row.ours_turns ?? 0,
      tokens: tokenBuckets(row.tokens),
      oursTokens: tokenBuckets(row.ours_tokens),
      cost: row.cost_usd ?? null,
      unpricedRequests: row.unpriced_requests ?? 0,
      oursCost: row.ours_cost_usd ?? null,
      oursUnpricedRequests: row.ours_unpriced_requests ?? 0,
    }),
    // 캐시가 입력의 일부이므로 분모는 입력 하나다. 카드로는 서지 않고, 이
    // 값이 필요한 곳이 하나 더 늘면 여기 한 자리에서 답한다.
    reuse: (sum) => (sum.input > 0 ? sum.cacheRead / sum.input : null),
    /* 세 조각이 정확히 `입력 + 출력`이 된다. 추론 출력은 이미 출력 안에 든
     * 몫이라 쌓지 않는다 — 쌓으면 한 번 쓴 토큰을 두 번 그리게 되고, 그건
     * 스캐너가 존재하는 이유인 그 오류다(codex_tokens.rs `CodexTokens`). */
    segments: (day) => [
      { key: "cache-read", word: t("tokens.cachedInput", "캐시 입력"), value: day.cacheRead },
      {
        key: "input",
        word: t("tokens.uncachedInput", "신규 입력"),
        value: Math.max(0, day.input - day.cacheRead),
      },
      { key: "output", word: t("tokens.output", "출력"), value: day.output },
    ],
    columns: () => [
      { word: t("tokens.input", "입력"), of: (row) => tokenCount(row.input) },
      { word: t("tokens.cachedInput", "캐시 입력"), of: (row) => tokenCount(row.cacheRead) },
      { word: t("tokens.output", "출력"), of: (row) => tokenCount(row.output) },
      { word: t("tokens.reasoning", "추론 출력"), of: (row) => tokenCount(row.reasoning) },
      { word: t("tokens.cost", "비용"), of: (row) => tokenUsageCost(row) },
    ],
    countWord: () => t("tokens.turnCount", "턴"),
    recentWords: 0,
    recent: (mine) => [
      { word: t("tokens.turnCount", "턴"), of: (one) => tokenCount(tokenSide(one, mine).turns) },
      { word: t("tokens.input", "입력"), of: (one) => tokenShort(tokenSide(one, mine).input) },
      { word: t("tokens.cachedInput", "캐시 입력"), of: (one) => tokenShort(tokenSide(one, mine).cacheRead) },
      { word: t("tokens.output", "출력"), of: (one) => tokenShort(tokenSide(one, mine).output) },
      { word: t("tokens.cost", "비용"), of: (one) => tokenUsageCost(tokenSide(one, mine)) },
    ],
    cards: (slice) => [
      { glyph: "upload", word: t("tokens.inputTokens", "입력 토큰"), said: tokenShort(slice.sum.input) },
      { glyph: "download", word: t("tokens.outputTokens", "출력 토큰"), said: tokenShort(slice.sum.output) },
      { glyph: "ft-database", word: t("tokens.cachedInput", "캐시 입력"), said: tokenShort(slice.sum.cacheRead) },
      { glyph: "memory", word: t("tokens.reasoning", "추론 출력"), said: tokenShort(slice.sum.reasoning) },
      { glyph: "circle-dashed", word: t("tokens.coldTurns", "캐시 미사용 턴"), said: tokenPercent(slice.cold) },
      {
        glyph: "columns",
        word: t("tokens.sessionsTurns", "대화 / 턴"),
        said: `${tokenCount(slice.sessions.length)} / ${tokenCount(slice.sum.turns)}`,
      },
      { glyph: "book", word: t("tokens.estimatedCost", "추정 비용"), said: tokenUsageCost(slice.sum) },
    ],
    note: () =>
      t(
        "tokens.reasoningNote",
        "추론 출력은 이미 출력 안에 들어 있고, 금액은 입력·캐시 입력·출력으로만 셈합니다",
      ),
    counted: (held) =>
      t("tokens.countedCodex", "파일 {{files}}개에서 이벤트 {{events}}개를 읽어 중복 {{folded}}개 접음", {
        files: tokenCount(held.files),
        events: tokenCount(held.events),
        folded: tokenCount(held.folded),
      }),
    undated: (count) => t("tokens.undatedTurns", "날짜가 없어 빠진 턴 {{count}}개", { count }),
    bare: (held) => !held || (held.events ?? 0) === 0,
  },
];

/* 화면이 물어볼 수 있는 창(窓)들 — 전부 "오늘부터 뒤로 N일"이다.
 *
 * 접미 구간이라는 것이 설계의 전부다: 한 대화가 구간에 걸치는지를 마지막
 * 활동 하루만 보고 정확히 답할 수 있고(Orca도 같은 이유로 그렇게 한다 —
 * claude-usage-scope-filters.ts:32), 그래서 스캔 한 번의 결과를 디스크를 다시
 * 걷지 않고 네 구간 전부로 자를 수 있다. */
const TOKEN_RANGES = [
  { id: "7d", days: 7, key: "tokens.range7d", word: "최근 7일" },
  { id: "30d", days: 30, key: "tokens.range30d", word: "최근 30일" },
  { id: "90d", days: 90, key: "tokens.range90d", word: "최근 90일" },
  { id: "all", days: null, key: "tokens.rangeAll", word: "전체 기간" },
];

/* 어디까지를 볼 것인가. `ours`는 이 창이 아는 워크스페이스에서 일어난 것만 —
 * 백엔드가 행마다 답해 둔 `ours` 한 칸이 그 판정 전부다. */
const TOKEN_SCOPES = [
  { id: "ours", key: "tokens.scopeOurs", word: "이 앱의 워크스페이스만" },
  { id: "all", key: "tokens.scopeAll", word: "이 기기 전체" },
];

const TOKENS_RANGE_DEFAULT = "30d";
const TOKENS_SCOPE_DEFAULT = "ours";

/* 위치 표에 세우는 줄 수. 나머지는 한 줄로 접히되 사라지지는 않는다 —
 * Orca는 다섯 줄에서 잘라 버려서 표의 합이 자기 헤드라인과 다르다
 * (UsageBreakdownSection.tsx:44). */
const TOKENS_ROLLUP_ROWS = 8;

/* 최근 대화 표의 길이(Orca `limit = 12`, claude-usage-session-rows.ts:14). */
const TOKENS_SESSION_ROWS = 10;

/* 막대 몇 개를 그릴 것인가 — 그리고 그 축은 데이터가 아니라 달력이다.
 * Orca는 "존재하는 마지막 열 줄"을 그려서(ClaudeUsageDailyChart.tsx:50) 사흘을
 * 건너뛴 두 날이 나란히 선다. 쉰 날도 칸을 갖는 것이 이 차트와 저 차트의 차이다. */
const TOKENS_CHART_DAYS = 30;
const TOKENS_CHART_STEP = 10;
const TOKENS_CHART_BAR = 8;
const TOKENS_CHART_HEIGHT = 120;
/* 0이 아닌 조각은 결코 보이지 않는 높이로 그려지지 않는다. */
const TOKENS_CHART_MIN_BAR = 1;
/* 쓴 것이 없는 날이 남기는 자국. 없음도 그려야 없음이 보인다. */
const TOKENS_CHART_BASELINE = 1;

/* 카드와 막대의 큰 수를 줄이는 자리들. 표는 여기 오지 않는다. */
const TOKENS_SHORT_TIERS = [
  [1_000_000_000, "B"],
  [1_000_000, "M"],
  [1_000, "k"],
];

function tokenProvider(id) {
  return TOKEN_PROVIDERS.find((one) => one.id === id) ?? TOKEN_PROVIDERS[0];
}

/* 세션 행이 싣고 온 토큰 묶음을 이 화면의 낱말로. 두 벤더가 서로 다른 이름의
 * 같은 자리를 쓰므로 여기서 한 번만 옮긴다. */
function tokenBuckets(held) {
  return {
    input: held?.input ?? 0,
    output: held?.output ?? 0,
    cacheRead: held?.cache_read ?? held?.cached_input ?? 0,
    cacheWrite: held?.cache_create ?? 0,
    reasoning: held?.reasoning_output ?? 0,
  };
}

/* 지금 보고 있는 범위가 고르는 절반. 대화 한 줄은 두 벌의 숫자를 들고 온다 —
 * 전체와, 그중 우리 워크스페이스에서 일어난 몫. */
function tokenSide(one, mine) {
  const held = mine ? one.oursTokens : one.tokens;
  return {
    input: held.input,
    output: held.output,
    cacheRead: held.cacheRead,
    cacheWrite: held.cacheWrite,
    reasoning: held.reasoning,
    turns: mine ? one.oursTurns : one.turns,
    cost: mine ? one.oursCost : one.cost,
    unpricedRequests: mine ? one.oursUnpricedRequests : one.unpricedRequests,
  };
}

function buildTokensView() {
  const root = document.createElement("section");
  root.className = "file-view tokens-view";
  // The first leaf's copy answers to this name, exactly as the surfaces the
  // markup declares do — `docHost` strips it from every clone after.
  root.id = "tokens-view";
  root.hidden = true;
  const head = document.createElement("header");
  head.className = "tokens-head";
  const name = document.createElement("span");
  name.className = "tokens-name";
  name.dataset.i18n = "tokens.title";
  name.textContent = t("tokens.title", "토큰 사용량");
  const pick = document.createElement("div");
  pick.className = "tokens-pick";
  for (const provider of TOKEN_PROVIDERS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "btn tokens-provider";
    one.dataset.provider = provider.id;
    one.textContent = provider.name;
    pick.appendChild(one);
  }
  const note = document.createElement("span");
  note.className = "tokens-note";
  note.dataset.i18n = "tokens.estimate";
  note.textContent = t("tokens.estimate", "추정치 · API 환산");
  const gap = document.createElement("span");
  gap.className = "tokens-gap";
  // 필터는 사이드바의 표시 메뉴와 같은 문법으로 연다 — 이 창에 메뉴는 한
  // 종류뿐이고, 두 번째 문법은 두 번째로 배워야 하는 것이다.
  //
  // 지어지는 판은 로드 시점 낱말을 굽는다(보드 메모 6) — 그래서 이 단추는
  // 키를 입고 다니고, docHost가 판을 붙일 때 applyLocale이 갈아입힌다.
  const sift = document.createElement("button");
  sift.type = "button";
  sift.className = "btn tokens-filter";
  sift.dataset.i18nAria = "tokens.filters";
  sift.dataset.i18nTitle = "tokens.filters";
  sift.setAttribute("aria-label", t("tokens.filters", "표시 범위"));
  sift.dataset.tip = t("tokens.filters", "표시 범위");
  sift.innerHTML = icon("sliders");
  const again = document.createElement("button");
  again.type = "button";
  again.className = "btn tokens-refresh";
  again.dataset.i18n = "tokens.refresh";
  again.textContent = t("tokens.refresh", "다시 읽기");
  head.append(name, pick, note, gap, sift, again);
  const body = document.createElement("div");
  body.className = "tokens-body";
  root.append(head, body);
  return root;
}

/* 큰 수는 자릿점으로, 돈은 두 자리로 — 로케일의 것이 아니라 이 창의 것이다.
 * 숫자 표기를 로케일에 맡기면 같은 화면이 언어마다 다른 폭으로 흔들린다. */
function tokenCount(count) {
  return String(count).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

function tokenCost(dollars) {
  if (dollars === null || dollars === undefined) return "—";
  // 1센트 밑을 두 자리로 자르면 전부 $0.00이 된다 — 쓴 적이 있는데 안 썼다고
  // 말하는 숫자다. Orca도 같은 문턱에서 네 자리로 내려간다
  // (usage-formatters.ts:12).
  const digits = dollars > 0 && dollars < 0.01 ? 4 : 2;
  return `$${dollars.toFixed(digits).replace(/\B(?=(\d{3})+(?!\d)\.)/g, ",")}`;
}

function tokenUsageCost(row) {
  return formatUsageCost(row.cost, row.unpricedRequests, row.turns > 0, tokenCost);
}

/* 카드와 막대에서만 줄인다 — 표는 정확한 자릿수를 보러 가는 곳이다. */
function tokenShort(count) {
  for (const [floor, mark] of TOKENS_SHORT_TIERS) {
    if (count >= floor) return `${(count / floor).toFixed(1)}${mark}`;
  }
  return tokenCount(count);
}

function tokenPercent(share) {
  return share === null || share === undefined ? "—" : `${Math.round(share * 100)}%`;
}

/* 어느 달력 하루인가. `toISOString`은 여기서 쓸 수 없다 — 그건 UTC이고, 행은
 * 부르는 쪽의 오프셋으로 철해졌으므로 UTC 열쇠는 잘라내는 자리를 하루까지
 * 밀어 버린다. */
function tokenDayKey(at) {
  const month = String(at.getMonth() + 1).padStart(2, "0");
  const day = String(at.getDate()).padStart(2, "0");
  return `${at.getFullYear()}-${month}-${day}`;
}

/* `key`로부터 `back`일 앞선 달력 하루. 월·연을 넘는 셈은 Date가 한다. */
function tokenDayShift(key, back) {
  const [year, month, day] = key.split("-").map(Number);
  return tokenDayKey(new Date(year, month - 1, day - back));
}

/* 표 한 장. `numericFrom`부터가 숫자 칸이다 — 오른쪽 정렬과 탭 숫자는 자릿수를
 * 견주라고 있는 것이고, 낱말을 그렇게 세우면 브랜치 이름이 오른쪽 끝에 매달린다. */
function tokensTable(head, rows, numericFrom = 1) {
  const table = document.createElement("table");
  table.className = "tokens-table";
  const top = document.createElement("thead");
  const topRow = document.createElement("tr");
  head.forEach((cell, at) => {
    const th = document.createElement("th");
    th.textContent = cell;
    if (at >= numericFrom) th.className = "tokens-num";
    topRow.appendChild(th);
  });
  top.appendChild(topRow);
  const trunk = document.createElement("tbody");
  for (const row of rows) {
    const tr = document.createElement("tr");
    const cells = Array.isArray(row) ? row : row.cells;
    if (!Array.isArray(row) && row.tip) tr.dataset.tip = row.tip;
    cells.forEach((cell, at) => {
      const td = document.createElement("td");
      td.textContent = cell;
      if (at >= numericFrom) td.className = "tokens-num";
      tr.appendChild(td);
    });
    trunk.appendChild(tr);
  }
  table.append(top, trunk);
  return table;
}

/* ---- 하나의 문 --------------------------------------------------------------
 *
 * 화면의 모든 숫자가 여기서 나온다 — 카드도, 차트도, 네 표도. 같은 부분집합에서
 * 나오지 않으면 "이번 주 대화 3개"와 "최근 대화 일곱 줄"이 한 화면 안에서 서로를
 * 반박한다. 스캔의 통짜 합계(`models`·`total`·`cost_usd`·`unpriced`)는 이 화면
 * 어디에서도 읽지 않는다: 그것들은 코퍼스 전체의 사실이고, 걸러진 화면에 그대로
 * 실으면 카드와 표가 다른 기간을 말한다.
 *
 * 자르기는 창에서 한다. 디스크는 세 번만 걷는다 — 처음 열 때, 아직 안 읽은
 * 장부로 옮길 때, 그리고 "다시 읽기". 세 부분 열쇠(날짜·모델·자리)가 있는 이유가
 * 이것이고, 옆에 선 프로바이더 단추가 이미 같은 약속을 하고 있다. */
let tokensSliceCache = null;

function tokensSlice(held, provider, range, scope) {
  const span = TOKEN_RANGES.find((one) => one.id === range) ?? TOKEN_RANGES[0];
  const today = tokenDayKey(new Date());
  if (
    tokensSliceCache
    && tokensSliceCache.held === held
    && tokensSliceCache.provider === provider.id
    && tokensSliceCache.range === span.id
    && tokensSliceCache.scope === scope
    && tokensSliceCache.today === today
  ) {
    return tokensSliceCache.value;
  }
  const cutoff = span.days === null
    ? null
    : tokenDayShift(today, span.days - 1);
  const mine = scope === "ours";
  const days = (held?.days ?? [])
    .map(provider.day)
    .filter((row) => (cutoff === null || row.date >= cutoff) && (!mine || row.ours));
  const sessions = (held?.sessions ?? [])
    .map(provider.session)
    .filter((one) => (cutoff === null || one.date >= cutoff) && (!mine || one.ours));
  const sum = {
    input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0,
    turns: 0, cold: 0, cost: null, unpricedRequests: 0,
  };
  const byModel = new Map();
  const byPlace = new Map();
  const unpriced = new Set();
  for (const row of days) {
    sum.input += row.input;
    sum.output += row.output;
    sum.cacheRead += row.cacheRead;
    sum.cacheWrite += row.cacheWrite;
    sum.reasoning += row.reasoning;
    sum.turns += row.turns;
    sum.cold += row.cold;
    // 값이 없는 것과 0인 것을 가른다: 요율을 모르는 모델만 있는 구간은 "$0"이
    // 아니라 "—"다(Orca hasAnyBillableCost와 같은 주장).
    if (row.cost !== null) sum.cost = (sum.cost ?? 0) + row.cost;
    const unknown = row.unpricedRequests || (row.cost === null ? row.turns : 0);
    sum.unpricedRequests += unknown;
    if (row.cost === null || unknown > 0) unpriced.add(row.model);
    for (const [into2, key, word] of [
      [byModel, row.model, row.model],
      [byPlace, row.project, row.label],
    ]) {
      const into = into2.get(key)
        ?? { key, word, turns: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0, cost: null, unpricedRequests: 0 };
      into.turns += row.turns;
      into.input += row.input;
      into.output += row.output;
      into.cacheRead += row.cacheRead;
      into.cacheWrite += row.cacheWrite;
      into.reasoning += row.reasoning;
      if (row.cost !== null) into.cost = (into.cost ?? 0) + row.cost;
      into.unpricedRequests += unknown;
      // 자리의 이름은 처음 본 것이 정본이다 — 같은 열쇠는 같은 자리다.
      if (into.word === null && word !== null && word !== undefined) into.word = word;
      into2.set(key, into);
    }
  }
  // 스캐너가 쓰는 그 무게로 정렬한다 — 창과 백엔드가 같은 순서로 읽도록.
  const heaviest = (rows) => [...rows.values()].sort((left, right) =>
    (right.input + right.output + right.cacheRead + right.cacheWrite)
      - (left.input + left.output + left.cacheRead + left.cacheWrite)
    || String(left.key).localeCompare(String(right.key)));
  const models = heaviest(byModel);
  const places = heaviest(byPlace);
  const result = {
    days,
    sessions,
    sum,
    models,
    places,
    unpriced: [...unpriced].sort(),
    reuse: provider.reuse(sum),
    // 캐시를 하나도 읽지 않은 턴의 비율. 턴이 없으면 비율도 없다.
    cold: sum.turns > 0 ? sum.cold / sum.turns : null,
    empty: days.length === 0,
  };
  tokensSliceCache = { held, provider: provider.id, range: span.id, scope, today, value: result };
  return result;
}

/* 카드가 쓰는 글리프. `icon()`은 문자열을 돌려주고 이 길은 그릴 때마다
 * 지나가므로, 여기서는 노드를 짓는다 — 그리는 길에서 innerHTML은 쓰지 않는다. */
function iconNode(name) {
  const mark = document.createElementNS(GRAPH_NS, "svg");
  mark.setAttribute("class", "icon");
  mark.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(GRAPH_NS, "use");
  use.setAttribute("href", `#i-${name}`);
  mark.appendChild(use);
  return mark;
}

function tokensCards(provider, slice) {
  const cards = document.createElement("div");
  cards.className = "tokens-cards";
  for (const one of provider.cards(slice)) {
    const card = document.createElement("div");
    card.className = "tokens-card";
    const mark = document.createElement("span");
    mark.className = "tokens-card-mark";
    mark.appendChild(iconNode(one.glyph));
    const body = document.createElement("div");
    body.className = "tokens-card-body";
    const said = document.createElement("span");
    said.className = "tokens-card-value";
    said.textContent = one.said;
    const word = document.createElement("span");
    word.className = "tokens-card-label";
    word.textContent = one.word;
    body.append(said, word);
    card.append(mark, body);
    cards.appendChild(card);
  }
  return cards;
}

/* 날짜별 막대 — 축은 달력이다.
 *
 * 하루를 건너뛴 두 날이 나란히 서면 그림이 거짓말을 한다. 그래서 자리는 데이터가
 * 아니라 달력이 정하고, 아무것도 쓰지 않은 날은 바닥에 자국 하나를 남긴다. */
function tokensChart(provider, slice) {
  const byDay = new Map();
  for (const row of slice.days) {
    const held = byDay.get(row.date)
      ?? { date: row.date, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
    held.input += row.input;
    held.output += row.output;
    held.cacheRead += row.cacheRead;
    held.cacheWrite += row.cacheWrite;
    byDay.set(row.date, held);
  }
  const dates = [...byDay.keys()].sort();
  const last = dates[dates.length - 1];
  const first = [
    tokenDayShift(last, TOKENS_CHART_DAYS - 1),
    dates[0],
  ].sort().pop();
  const columns = [];
  for (let day = first; day <= last; day = tokenDayShift(day, -1)) {
    const held = byDay.get(day) ?? { date: day, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
    const segments = provider.segments(held).filter((one) => one.value > 0);
    columns.push({
      date: day,
      segments,
      total: segments.reduce((sum, one) => sum + one.value, 0),
    });
  }
  let tallest = 1;
  for (const column of columns) {
    if (column.total > tallest) tallest = column.total;
  }
  const figure = document.createElement("figure");
  figure.className = "tokens-chart";
  const scale = document.createElement("div");
  scale.className = "tokens-chart-scale";
  const peak = document.createElement("span");
  peak.className = "tokens-chart-peak";
  peak.textContent = tokenShort(tallest);
  scale.appendChild(peak);
  const plot = document.createElementNS(GRAPH_NS, "svg");
  plot.setAttribute("class", "tokens-chart-plot");
  plot.setAttribute("role", "img");
  plot.setAttribute("preserveAspectRatio", "none");
  plot.setAttribute(
    "viewBox",
    `0 0 ${columns.length * TOKENS_CHART_STEP} ${TOKENS_CHART_HEIGHT}`,
  );
  // 막대는 장식이다. 이 그림의 접근 가능한 원본은 바로 아래 날짜별 표이고,
  // 거기에는 같은 숫자가 전부 글자로 서 있다.
  plot.setAttribute(
    "aria-label",
    t("tokens.chartAria", "최근 {{days}}일 일별 토큰 사용량", { days: columns.length }),
  );
  columns.forEach((column, at) => {
    const left = at * TOKENS_CHART_STEP + (TOKENS_CHART_STEP - TOKENS_CHART_BAR) / 2;
    if (column.total === 0) {
      const bare = document.createElementNS(GRAPH_NS, "rect");
      bare.setAttribute("class", "tokens-chart-empty");
      bare.setAttribute("x", String(left));
      bare.setAttribute("y", String(TOKENS_CHART_HEIGHT - TOKENS_CHART_BASELINE));
      bare.setAttribute("width", String(TOKENS_CHART_BAR));
      bare.setAttribute("height", String(TOKENS_CHART_BASELINE));
      plot.appendChild(bare);
    }
    let stacked = 0;
    for (const one of column.segments) {
      const high = Math.max(
        TOKENS_CHART_MIN_BAR,
        Math.round((one.value / tallest) * TOKENS_CHART_HEIGHT),
      );
      const bar = document.createElementNS(GRAPH_NS, "rect");
      bar.setAttribute("class", `tokens-chart-seg tokens-chart-seg--${one.key}`);
      bar.setAttribute("x", String(left));
      bar.setAttribute("y", String(TOKENS_CHART_HEIGHT - stacked - high));
      bar.setAttribute("width", String(TOKENS_CHART_BAR));
      bar.setAttribute("height", String(high));
      plot.appendChild(bar);
      stacked += high;
    }
    // 하나의 판정 사각형이 칸 전체를 덮는다 — 1px 조각을 겨누게 하지 않는다.
    const hit = document.createElementNS(GRAPH_NS, "rect");
    hit.setAttribute("class", "tokens-chart-hit");
    hit.setAttribute("x", String(at * TOKENS_CHART_STEP));
    hit.setAttribute("y", "0");
    hit.setAttribute("width", String(TOKENS_CHART_STEP));
    hit.setAttribute("height", String(TOKENS_CHART_HEIGHT));
    hit.dataset.tip = t("tokens.chartDay", "{{date}} · 토큰 {{total}}", {
      date: column.date,
      total: tokenShort(column.total),
    });
    plot.appendChild(hit);
  });
  const axis = document.createElement("div");
  axis.className = "tokens-chart-days";
  for (const day of [columns[0]?.date ?? "", columns[columns.length - 1]?.date ?? ""]) {
    const said = document.createElement("span");
    // 연도는 서른 개의 막대 밑에서 서른 번 같은 말을 한다 — 월·일만 남긴다.
    said.textContent = day.slice(5);
    axis.appendChild(said);
  }
  const key = document.createElement("ol");
  key.className = "tokens-legend";
  for (const one of provider.segments({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 })) {
    const item = document.createElement("li");
    const dot = document.createElement("span");
    dot.className = `tokens-swatch tokens-swatch--${one.key}`;
    dot.setAttribute("aria-hidden", "true");
    const word = document.createElement("span");
    word.textContent = one.word;
    item.append(dot, word);
    key.appendChild(item);
  }
  figure.append(scale, plot, axis, key);
  return figure;
}

/* 자리에 붙일 이름. 백엔드는 낱말이 없는 자리를 `null`로 두고 창이 말한다 —
 * 한 언어로 구운 문장이 네 언어의 창에 닿지 않도록(usage_places 모듈 주석). */
function tokenPlaceWord(word) {
  return word ?? t("tokens.placeUnknown", "위치 없음");
}

/* 위치 표 — 여덟 줄과, 나머지를 합쳐 든 한 줄.
 *
 * 꼬리를 그냥 자르면 표의 합이 바로 위 카드와 달라진다. Orca는 다섯 줄에서
 * 자르고 나머지를 말하지 않는다(UsageBreakdownSection.tsx:44); 여기서는 접되
 * 잃지 않는다. */
function tokensRollupRows(provider, rows, name) {
  const columns = provider.columns();
  const head = [name, provider.countWord(), ...columns.map((one) => one.word)];
  const shown = rows.slice(0, TOKENS_ROLLUP_ROWS);
  const body = shown.map((row) => [
    tokenPlaceWord(row.word),
    tokenCount(row.turns),
    ...columns.map((one) => one.of(row)),
  ]);
  const rest = rows.slice(TOKENS_ROLLUP_ROWS);
  if (rest.length > 0) {
    const folded = rest.reduce((sum, row) => ({
      turns: sum.turns + row.turns,
      input: sum.input + row.input,
      output: sum.output + row.output,
      cacheRead: sum.cacheRead + row.cacheRead,
      cacheWrite: sum.cacheWrite + row.cacheWrite,
      reasoning: sum.reasoning + row.reasoning,
      cost: row.cost === null ? sum.cost : (sum.cost ?? 0) + row.cost,
      unpricedRequests: sum.unpricedRequests + row.unpricedRequests,
    }), {
      turns: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0, cost: null, unpricedRequests: 0,
    });
    body.push([
      t("tokens.placeRest", "그 외 {{count}}곳", { count: tokenCount(rest.length) }),
      tokenCount(folded.turns),
      ...columns.map((one) => one.of(folded)),
    ]);
  }
  return { head, body };
}

/* 최근 대화 표. 한 줄이 어디에 있었다고 말할 것인가 — 한 자리에 머문 대화는
 * 그 자리의 이름을, 옮겨 다닌 대화는 몇 곳을 더 거쳤는지까지. 가장 무거운
 * 자리 하나만 적으면 나머지가 조용히 사라진다. */
function tokensSessionRows(provider, sessions, mine) {
  const columns = provider.recent(mine);
  // 마지막 활동·위치·모델은 언제나 낱말이고, 그 뒤로 벤더가 낱말을 하나 더
  // 둘 수 있다(claude의 브랜치). 숫자는 그다음부터다.
  const numericFrom = 3 + (provider.recentWords ?? 0);
  const head = [
    t("tokens.lastActive", "마지막 활동"),
    t("tokens.place", "위치"),
    t("tokens.model", "모델"),
    ...columns.map((one) => one.word),
  ];
  const body = sessions.slice(0, TOKENS_SESSION_ROWS).map((one) => {
    const named = tokenPlaceWord(mine ? one.oursLabel : one.label);
    const spread = mine ? one.oursPlaces : one.places;
    const more = t("tokens.placeMore", "외 {{count}}곳", { count: tokenCount(spread - 1) });
    const place = spread > 1 ? `${named} · ${more}` : named;
    return {
      // 표의 칸은 날짜별 표와 같은 낱말을 쓰고, 정확한 시각은 줄의 툴팁이 든다.
      tip: new Date(one.at).toLocaleString(),
      cells: [
        one.date,
        place,
        one.model ?? "—",
        ...columns.map((column) => column.of(one)),
      ],
    };
  });
  return { head, body, numericFrom };
}

function tokensSection(word) {
  const name = document.createElement("h3");
  name.className = "tokens-section";
  name.textContent = word;
  return name;
}

function tokensQuiet(word) {
  const said = document.createElement("p");
  said.className = "tokens-quiet";
  said.textContent = word;
  return said;
}

function paintTokensView(tab) {
  const host = docHost(tab.pane, "tokens");
  // ⌘F 바가 이 판에서 죽어 있던 자리 — 바는 `dataset.tab`으로 자기 탭을
  // 찾는다(buildDocFindBar), 그리고 이 판은 그 이름을 달아 준 적이 없었다.
  host.dataset.tab = tab.id;
  const body = host.querySelector(".tokens-body");
  const provider = tokenProvider(tab.provider);
  const held = tab.scans[provider.id];
  host.querySelector(".tokens-refresh").disabled = Boolean(tab.reading);
  host.querySelector(".tokens-filter").disabled = Boolean(tab.reading);
  // 전환 중에도 어느 장부를 보고 있는지는 항상 표시된다 — 읽는 동안 누르는
  // 것만 막는다(두 스캔이 한 판을 두고 경주하면 늦게 온 쪽이 이긴 척한다).
  for (const button of host.querySelectorAll(".tokens-provider")) {
    button.classList.toggle("is-active", button.dataset.provider === tab.provider);
    button.disabled = Boolean(tab.reading);
  }
  body.replaceChildren();
  if (tab.reading) {
    body.appendChild(tokensQuiet(t("tokens.reading", "전사를 읽는 중…")));
    return;
  }
  // 언제 읽었고 무엇을 보고 있는가 — 한 줄로. 상대시각은 다음 그리기까지
  // 늙는다(타이머는 달지 않는다); 정확한 시각은 이 줄의 툴팁이 든다.
  const status = document.createElement("p");
  status.className = "tokens-status";
  const when = tab.readAt
    ? t("tokens.readAgo", "{{when}} 전에 읽음", { when: agoWord(tab.readAt, Date.now()) })
    : t("tokens.readNever", "아직 읽지 않음");
  const scopeWord = TOKEN_SCOPES.find((one) => one.id === tab.scope) ?? TOKEN_SCOPES[0];
  const rangeWord = TOKEN_RANGES.find((one) => one.id === tab.range) ?? TOKEN_RANGES[0];
  // 낱말을 먼저 꺼내 두고 잇는다 — 템플릿 구멍 바로 뒤에 `t(` 가 붙으면
  // 호출을 세는 게이트가 앞 이름과 붙여 읽는다(`whent`).
  const said = t(scopeWord.key, scopeWord.word);
  const spanned = t(rangeWord.key, rangeWord.word);
  status.textContent = `${when} · ${said} · ${spanned}`;
  if (tab.readAt) status.dataset.tip = new Date(tab.readAt).toLocaleString();
  body.appendChild(status);
  // 세 가지 빈 상태는 서로 다른 사실이고 사람이 할 일도 다르다: 읽을 전사가
  // 아예 없는 것, 이 범위에 없는 것, 이 구간에 없는 것.
  if (provider.bare(held)) {
    body.appendChild(tokensQuiet(t("tokens.empty", "읽을 전사가 없습니다")));
    return;
  }
  const slice = tokensSlice(held, provider, tab.range, tab.scope);
  if (slice.empty) {
    body.appendChild(tokensQuiet(
      tab.scope === "ours"
        ? t(
          "tokens.emptyScope",
          "이 앱의 워크스페이스에는 읽을 것이 없습니다 — 범위를 이 기기 전체로 바꿔 보세요",
        )
        : t("tokens.emptyRange", "이 기간에는 읽을 것이 없습니다"),
    ));
    return;
  }
  body.append(tokensCards(provider, slice), tokensQuiet(provider.note()));
  body.appendChild(tokensQuiet(provider.counted(held)));
  // 숨기지 않는 세 가지: 요율을 모르는 모델, 날짜가 없어 빠진 기록, 그리고
  // 목록에서 잘려 나간 오래된 대화.
  if (slice.unpriced.length) {
    body.appendChild(tokensQuiet(
      t("tokens.unpriced", "요율 미상이라 금액에서 빠짐: {{models}}", {
        models: slice.unpriced.join(", "),
      }),
    ));
  }
  if (held.undated > 0) {
    body.appendChild(tokensQuiet(provider.undated(tokenCount(held.undated))));
  }
  const dropped = (held.sessions_seen ?? 0) - (held.sessions?.length ?? 0);
  if (dropped > 0) {
    body.appendChild(tokensQuiet(
      t("tokens.sessionsLeftOut", "오래된 대화 {{count}}개는 목록에서 뺐습니다", {
        count: tokenCount(dropped),
      }),
    ));
  }
  body.append(
    tokensSection(t("tokens.dailyChart", "일별 추이")),
    tokensChart(provider, slice),
  );
  const byModel = tokensRollupRows(provider, slice.models, t("tokens.model", "모델"));
  body.append(
    tokensSection(t("tokens.byModel", "모델별")),
    tokensTable(byModel.head, byModel.body),
  );
  const byPlace = tokensRollupRows(provider, slice.places, t("tokens.place", "위치"));
  body.append(
    tokensSection(t("tokens.byPlace", "위치별")),
    tokensTable(byPlace.head, byPlace.body),
  );
  const recent = tokensSessionRows(provider, slice.sessions, tab.scope === "ours");
  body.append(
    tokensSection(t("tokens.recent", "최근 대화")),
    tokensTable(recent.head, recent.body, recent.numericFrom),
  );
  const columns = provider.columns();
  body.append(
    tokensSection(t("tokens.byDay", "날짜별")),
    tokensTable(
      [t("tokens.date", "날짜"), t("tokens.model", "모델"), ...columns.map((one) => one.word)],
      slice.days.map((row) => [row.date, row.model, ...columns.map((one) => one.of(row))]),
      2,
    ),
  );
}

/* 화면을 열고, 없으면 읽어 온다.
 *
 * 오프셋은 창이 넘긴다 — 하루는 사람의 단위이고 어느 자정을 말하는지는 이쪽만
 * 안다. `getTimezoneOffset`은 UTC 기준 서쪽이 양수라 부호를 뒤집는다.
 * 프로바이더마다 자기 칸에 내려앉으므로 전환은 다시 읽기가 아니다. */
async function readTokenUsage(tab) {
  const provider = tokenProvider(tab.provider);
  tab.reading = true;
  if (tab.id === activeTabId) paintTokensView(tab);
  try {
    tab.scans[provider.id] = await invoke(provider.command, {
      offsetMinutes: -new Date().getTimezoneOffset(),
    });
    tab.readAt = Date.now();
  } catch (error) {
    tab.scans[provider.id] = null;
    showError(error);
  }
  tab.reading = false;
  if (tabs.some((one) => one.id === tab.id)) paintTokensView(tab);
}

function releaseTokensView(tab) {
  const host = groups.get(tab.pane)?.tokensView;
  host?.querySelector(".tokens-body")?.replaceChildren();
  if (tab.scans) tab.scans = {};
  if (tokensSliceCache?.held && !tabs.some((other) => other !== tab && other.kind === "tokens")) {
    tokensSliceCache = null;
  }
}

function openTokensTab() {
  const held = tabs.find((tab) => tab.id === "tokens");
  if (held) {
    setActiveTab(held.id);
    return;
  }
  const tab = {
    id: "tokens",
    kind: "tokens",
    provider: "claude",
    range: TOKENS_RANGE_DEFAULT,
    scope: TOKENS_SCOPE_DEFAULT,
    reading: true,
    scans: {},
    readAt: null,
  };
  openTab(tab);
  void readTokenUsage(tabs.find((one) => one.id === "tokens") ?? tab);
}

/* 구간과 범위는 저장되지 않는다.
 *
 * 이 창의 규칙은 사이드바 표시 선택 옆에 적혀 있다(35377): 재시작을 건너 무엇이
 * **있는지**를 바꾸는 것만 저장을 얻고, 기본값으로 돌아오는 시야는 잃은 것이
 * 아니다. 게다가 이 탭은 `STAGE_STORED_KINDS`에 없어 재시작을 건너지 못한다 —
 * 살아남지 못하는 판의 필터를 저장하면 필터가 자기가 거르던 것보다 오래 산다.
 * Orca도 같은 두 필드를 저장하지 않는다(usage-provider-slices.ts). */
function setTokensRange(tab, id) {
  if (tab.range === id) return;
  tab.range = id;
  paintTokensView(tab);
}

function setTokensScope(tab, id) {
  if (tab.scope === id) return;
  tab.scope = id;
  paintTokensView(tab);
}

/* 필터 메뉴 — 범위 하나와 구간 하나. 고른 뒤에도 열려 있다: 7일과 30일을
 * 견주러 온 사람이 메뉴를 두 번 열 이유가 없다(Orca가 자기 라디오마다
 * `onSelect: preventDefault`를 다는 이유). */
function openTokensFilters(tab, anchor) {
  const bounds = anchor.getBoundingClientRect();
  openSidebarMenu(bounds.right, bounds.bottom + 6, [
    { caption: t("tokens.scope", "범위") },
    {
      segment: TOKEN_SCOPES.map((one) => ({ value: one.id, label: t(one.key, one.word) })),
      value: tab.scope,
      pick: (id) => setTokensScope(tab, id),
    },
    { caption: t("tokens.range", "기간") },
    {
      segment: TOKEN_RANGES.map((one) => ({ value: one.id, label: t(one.key, one.word) })),
      value: tab.range,
      pick: (id) => setTokensRange(tab, id),
    },
  ], anchor);
}

/* 판이 처음 붙을 때 한 번 — 전환·필터·다시 읽기가 이 판의 세 손짓이다.
 * 템플릿은 복제되므로(docHost) 청취자는 build가 아니라 여기 얹는다. */
function wireTokensView(host) {
  wireDocFind(host);
  host.addEventListener("click", (event) => {
    const tab = tabs.find((one) => one.id === "tokens");
    if (!tab || tab.reading) return;
    const picked = event.target.closest(".tokens-provider");
    if (picked) {
      if (picked.dataset.provider === tab.provider) return;
      tab.provider = picked.dataset.provider;
      // 이미 읽어 둔 장부는 그대로 보여 준다 — 전환은 시선을 옮기는 것이지
      // 디스크를 다시 걷는 것이 아니다. 다시 걷기는 "다시 읽기"의 일이다.
      if (tab.scans[tab.provider]) paintTokensView(tab);
      else void readTokenUsage(tab);
      return;
    }
    const sifting = event.target.closest(".tokens-filter");
    if (sifting) {
      openTokensFilters(tab, sifting);
      return;
    }
    if (event.target.closest(".tokens-refresh")) void readTokenUsage(tab);
  });
}

/* ---- 목차 (1-g37) ----
 *
 * Orca의 `MarkdownTableOfContentsPanel`에서 재어 온 숫자들. 들여쓰기는 12px에서
 * 시작해 단계마다 12px씩, 목차는 200px보다 좁아지지 않고 판의 절반보다 넓어지지
 * 않으며, 처음 서는 너비는 240px. 수준 단추의 5는 접을 수준이 아니라 "전부
 * 펼침"이다(Orca의 TOC_EXPAND_ALL_LEVEL). 문서 템플릿이 로드 중에
 * 지어지므로(`docTemplates` 고리), 이 수치들은 그보다 먼저 서 있어야 한다. */
const MD_TOC_INDENT_BASE = 12;
const MD_TOC_INDENT_STEP = 12;
const MD_TOC_MIN_WIDTH = 200;
const MD_TOC_DEFAULT_WIDTH = 240;
const MD_TOC_EXPAND_ALL = 5;

/* ---- 프리뷰에서 찾기 (1-g38) ----
 *
 * 질의의 크기는 브라우저 찾기가 재는 그 2KB와 같다 — 같은 사람이 같은 상자에
 * 같은 것을 친다. 하이라이트 두 이름은 등록부(CSS.highlights)의 열쇠고, 이
 * 창의 것이므로 우리 이름을 쓴다. 목차 수치와 같은 자리에 서는 이유도 같다:
 * 문서 템플릿이 로드 중에 지어진다. */
const DOC_SEARCH_QUERY_MAX_BYTES = 2 * 1024;
const DOC_SEARCH_HIGHLIGHT = "mdview-search-match";
const DOC_SEARCH_ACTIVE_HIGHLIGHT = "mdview-search-active-match";

/* ---- 표 (1-g39) ----
 *
 * Orca의 `CsvViewer`에서 재어 온 수치들. 줄 하나는 28px로 고정이고 — 그 고정이
 * 창 넓히기(virtualization)를 산수 한 줄로 만든다 — 화면 밖으로 열두 줄을 더
 * 그려 두어 스크롤이 빈 칸을 보이지 않게 한다. 칸의 너비는 글자 수 × 7px에
 * 여백 24px을 더해 80~320px 사이로 죈다: 폭을 재려고 백만 줄을 훑을 수는 없으니
 * 머리줄과 앞의 200줄만 본다. 냄새 맡기(구분자 추론)가 읽는 앞부분도 64KiB까지다.
 * 목차 수치와 같은 자리에 서는 이유도 같다: 문서 템플릿이 로드 중에 지어진다. */
const CSV_ROW_HEIGHT = 28;
const CSV_OVERSCAN = 12;
const CSV_MIN_COL_PX = 80;
const CSV_MAX_COL_PX = 320;
const CSV_ROW_NUMBER_COL_PX = 48;
const CSV_CHAR_PX = 7;
const CSV_CELL_PADDING_PX = 24;
const CSV_WIDTH_SAMPLE_ROWS = 200;
const CSV_SNIFF_LIMIT = 64 * 1024;
/* 바이트 순서 표시(U+FEFF). 첫 글자로 서 있으면 그것은 글자가 아니라 표식이다 —
 * 남겨 두면 첫 칸의 이름이 눈에 보이지 않게 달라진다. */
const CSV_BOM = 65279;
/* 빈칸으로 치는 코드 단위 — 탭, 세로 탭, 폼 피드, 공백, 줄바꿈 없는 공백. */
const CSV_BLANKS = new Set([9, 11, 12, 32, 160]);

/* Opening the same file twice is one tab, not two — and it re-reads, so the
 * second open is never a stale copy of the first. */
/* ---- where this window has been (titlebar ← →) ----
 *
 * Orca's arrows walk `worktreeNavHistory`: ONE stack holding workspaces and
 * the two page views — 작업 and 자동화 — deduplicated against the entry under
 * the cursor, capped at 50, and with entries whose workspace has since died
 * skipped rather than scrubbed (store-BgJxB0hr.js:30138-30252). Files are
 * not in it: opening a document never moves these arrows. Walking back and
 * then going somewhere NEW drops the forward half, which is what every
 * history in every application does. */
const navHistory = [];
let navHistoryAt = -1;
/* Only the arrow's own visit moves the cursor without adding an entry.
 * Another pick can reach the screen while that activation is still reading. */
let navigatingHistory = null;
const MAX_NAV_HISTORY = 50;
/* True while one page closes only because the other is opening — 작업↔자동화
 * 직행 — so the close is not read as a return to the terminal. */
let crossingPages = false;

/* A place that can still be gone to. The two views always can; a workspace
 * only while the catalog still lists it. */
function navEntryLive(entry) {
  if (entry === "tasks" || entry === "automations" || entry === "space") return true;
  return projects.some((project) =>
    project.worktrees.some((worktree) => worktree.path === entry));
}

function recordNavVisit(entry) {
  const walk = navigatingHistory;
  if (walk && navHistory[walk.to] === entry && (!walk.navigation || walk.navigation === latestNavigation)) {
    navigatingHistory = null;
    navHistoryAt = walk.to;
    paintHistoryButtons();
    return;
  }
  if (navHistory[navHistoryAt] === entry) return;
  navHistory.splice(navHistoryAt + 1);
  navHistory.push(entry);
  if (navHistory.length > MAX_NAV_HISTORY) {
    navHistory.splice(0, navHistory.length - MAX_NAV_HISTORY);
  }
  navHistoryAt = navHistory.length - 1;
  paintHistoryButtons();
}

function nextLiveNavIndex(step) {
  for (let at = navHistoryAt + step; at >= 0 && at < navHistory.length; at += step) {
    if (navEntryLive(navHistory[at])) return at;
  }
  return null;
}

function paintHistoryButtons() {
  el("nav-back").disabled = nextLiveNavIndex(-1) === null;
  el("nav-forward").disabled = nextLiveNavIndex(1) === null;
}

async function walkNavHistory(step) {
  const to = nextLiveNavIndex(step);
  if (to === null) return;
  const entry = navHistory[to];
  const walk = { to };
  navigatingHistory = walk;
  try {
    if (entry === "tasks") setTaskOpen(true);
    else if (entry === "automations") setAutoOpen(true);
    else if (entry === "space") setSpaceOpen(true);
    else {
      walk.navigation = beginNavigation();
      await activateWorktree(entry, { navigation: walk.navigation });
    }
  } finally {
    // A refusal leaves the cursor in place. A later arrow owns its own move.
    if (navigatingHistory === walk) navigatingHistory = null;
  }
}

el("nav-back").addEventListener("click", () => walkNavHistory(-1));
el("nav-forward").addEventListener("click", () => walkNavHistory(1));

async function openFile(path, opts = {}) {
  // What the sheet was opened for is on stage now, and a sheet over it would hide that it came (t-84803).
  if (!opts.prepareOnly) closeRailSheet("aside");
  // Already open with edits in it: show that, do not re-read. The second
  // open would otherwise hand the tab the text on disk and the person's
  // typing would be gone, from a click that only meant "go there".
  const held = tabs.find((tab) => tab.id === `file:${path}`);
  if (isDirty(held)) {
    if (!opts.prepareOnly) setActiveTab(held.id);
    return;
  }
  const worktree = activeWorktreePath;
  const recovery = unrestoredDrafts.get(worktree)?.get(`file:${path}`);
  const navigation = latestNavigation;
  const selected = activeTabId;
  const mode = renderedAs(path);
  const cm6Ready = mode === "text" || opts.raw ? ensureVendorCm6() : null;
  let opened;
  try {
    opened = await invoke("read_text_file", {
      path,
      ...(opts.allowMissing && { allowMissing: true }),
    });
  } catch (error) {
    cm6Ready?.catch(() => {});
    sayUnopened(path, error, opts);
    return;
  }
  if (cm6Ready) {
    try {
      await cm6Ready;
    } catch (error) {
      sayUnopened(path, error, opts);
      return;
    }
  }
  // Review notes are part of the first Markdown frame. Painting them a beat
  // later makes the document jump and briefly lies about the note count.
  if (mode === "markdown" && !opts.prepareOnly) await refreshDiffNotes();
  // `draft` and `saved` are set rather than left off: re-opening a tab merges
  // onto the one that is there, and an old draft left behind would be shown
  // as edits to a file that has since been re-read.
  const file = {
    id: `file:${path}`,
    kind: "file",
    path,
    text: opened.text,
    draft: opened.text,
    // What the file was when it was read. A save hands this back, and the
    // backend refuses if the file has moved since — which is the whole reason
    // an editor is safe to leave open while an agent works in the checkout.
    version: opened.version,
    stale: false,
    gone: opened.missing === true,
    saved: false,
    mode,
    preview: Boolean(opts.preview),
  };
  // A restore checks its visit and merges the draft after the last read,
  // before the editor can be mounted or take the keyboard.
  if (opts.prepareOnly) return file;
  const drafts = unrestoredDrafts.get(worktree);
  const waiting = drafts?.get(file.id);
  // Another read may already have consumed the draft, even if that tab
  // has since been saved or closed. Its earlier answer has no claim now.
  if (activeWorktreePath !== worktree || (recovery && recovery !== waiting)) return;
  markFirstRun("opened_file");
  if (waiting) {
    file.pane = waiting.pane;
    file.pinned = waiting.pinned;
    file.preview = false;
    file.draft = waiting.draft;
    protectRecoveredDraft(file);
    const strip = paneTabs(file.pane);
    drafts.delete(file.id);
    if (!drafts.size) unrestoredDrafts.delete(worktree);
    openTab(file, {
      before: strip[draftSeat(strip, waiting)],
      focus: navigation === latestNavigation && selected === activeTabId,
    });
  } else openTab(file);
  // A caller that named a line meant that line — a terminal printed
  // `src/foo.rs:42` and somebody clicked it. Asked for AFTER the tab exists,
  // because the editor is built from the tab and there is nothing to move
  // until there is one. A caller that named TEXT meant where it stands — a
  // conversation's edit row opens at what the edit wrote (t-6323 A2; the
  // extension hands its host the new string as `searchText`).
  const line = opts.line ?? lineOfText(opened.text, opts.search);
  if (line !== undefined) revealLine(`file:${path}`, line);
  if (!opts.readOnly && opened.missing !== true) {
    const openedTab = tabs.find((one) => one.id === `file:${path}`);
    if (openedTab) void fetchGitBlame(openedTab);
  }
}

/* The 1-based line where `search` first stands in `text`, or nothing. */
function lineOfText(text, search) {
  if (!search) return undefined;
  const at = text.indexOf(search);
  return at < 0 ? undefined : text.slice(0, at).split("\n").length;
}

/* Put a 1-based line of an open document under the reader's eye.
 *
 * The editor is not necessarily built yet — `openTab` paints on its own beat —
 * so this waits a frame the way `restoreEditorPlace` does, and gives up
 * quietly if the tab moved on. A line past the end of the file clamps rather
 * than throws: the output naming it may be older than the file. */
function revealLine(id, line) {
  requestAnimationFrame(() => {
    const tab = tabs.find((held) => held.id === id);
    if (!tab || tab.id !== activeTabId) return;
    const held = editorViews.get(tab.pane);
    if (!held || held.showing !== tab.id) return;
    const editor = held.editor;
    const wanted = Math.min(Math.max(1, line), editor.state.doc.lines);
    const at = editor.state.doc.line(wanted).from;
    editor.dispatch({
      selection: { anchor: at },
      effects: window.CM6.EditorView.scrollIntoView(at, { y: "center" }),
    });
  });
}

/* Which of Orca's viewers a path belongs to.
 *
 * By extension, never by content. A file called `notes.md` that happens to
 * open with a comma is a markdown file, and a viewer that guessed otherwise
 * would be arguing with the person who named it. */
const IMAGE_EXTENSIONS = new Set([
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "avif",
  "bmp",
  "ico",
  "svg",
]);

function extensionOf(path) {
  const name = basename(path);
  const at = name.lastIndexOf(".");
  return at <= 0 ? "" : name.slice(at + 1).toLowerCase();
}

function isImagePath(path) {
  return IMAGE_EXTENSIONS.has(extensionOf(path));
}

/* How a text file is drawn when it is opened. `text` is every other file —
 * the plain line list this viewer has always been. */
function renderedAs(path) {
  const extension = extensionOf(path);
  if (extension === "md" || extension === "markdown") return "markdown";
  if (extension === "csv" || extension === "tsv") return "csv";
  if (extension === "ipynb") return "notebook";
  // Orca's own two (store-BgJxB0hr.js:39114-39115), and its rich/source toggle
  // comes with them (MERMAID_VIEW_MODES, editor-panel-file-mode-ZhV2p83l.js:43).
  if (extension === "mmd" || extension === "mermaid") return "mermaid";
  return "text";
}

/* Orca's `ImageViewer`, as a tab of its own.
 *
 * Its own kind rather than a mode of the file viewer: there is no text to
 * fall back to, so a surface that could show either would spend half its
 * code answering a question that has one answer here. */
async function openImage(path, opts = {}) {
  let image;
  try {
    image = await invoke("read_image_file", { path });
  } catch (error) {
    sayUnopened(path, error, opts);
    return;
  }
  const tab = { id: `file:${path}`, kind: "image", path, image, preview: Boolean(opts.preview) };
  if (opts.prepareOnly) return tab;
  openTab(tab);
}

/* The one door every "show me this file" goes through, so the tree, quick
 * open and the reopen stack cannot disagree about what a `.png` is. */
function openPath(path, opts = {}) {
  if (isImagePath(path)) return openImage(path, opts);
  // 표로 태어난 파일은 표로 연다(1-g39). 무엇이 표인지는 이미 `renderedAs`가
  // 확장자로 답하고 있으므로 두 번째 목록을 두지 않는다 — 원본은 표의 툴바에
  // 있는 문이 연다.
  if (renderedAs(path) === "csv") return openCsv(path, opts);
  // 노트북도 제 판으로 연다(1-g40) — 어느 확장자가 무엇인지는 여전히
  // `renderedAs` 한 곳만 안다.
  if (renderedAs(path) === "notebook") return openIpynb(path, opts);
  return openFile(path, opts);
}

/* A file that would not open, said — or handed to the caller that asked to
 * hear it first (`unread`): a link that can still look for its file elsewhere
 * says nothing until the look has its answer (t-83039). */
function sayUnopened(path, error, opts) {
  if (opts.unread) opts.unread(error);
  else showError(`${path}: ${error}`);
}

function paintImageView(tab) {
  const view = docHost(tab.pane, "image");
  const shown = view.querySelector(".image-shown");
  const source = `data:${tab.image.mime};base64,${tab.image.data}`;
  // Only when it differs. Every leaf repaints on every stage change, and
  // re-assigning the same URL makes the webview decode the picture again.
  if (shown.getAttribute("src") !== source) shown.src = source;
  // The alt text is the file's name because that is what this image is: a
  // file being looked at, not an illustration with a meaning to convey.
  shown.alt = basename(tab.path);
  view.querySelector(".file-view-path").textContent = tab.path;
  view.querySelector(".file-view-note").textContent = t("file.imageSize", "{{size}} KB", {
    size: (tab.image.bytes / 1000).toFixed(1),
  });
}

/* One viewer element, repainted from whichever file tab is active. Holding a
 * DOM tree per tab would keep every file ever opened resident. */
function paintFileView(tab) {
  // The leaf that holds this tab, not the window's first one.
  const view = docHost(tab.pane, "file");
  view.dataset.tab = tab.id;
  view.dataset.path = tab.path;
  const body = view.querySelector(".file-body");
  body.replaceChildren();
  // Two bodies, one at a time. Markdown and CSV are drawn as what they are;
  // `원본` shows the source instead — and the source is the editor, because a
  // file you can read but not correct is a file you leave the window to fix.
  const showing = tab.mode !== "text" && !tab.raw ? tab.mode : "source";
  const editor = view.querySelector(".file-edit");
  body.hidden = showing === "source";
  editor.hidden = !body.hidden;
  body.className = `file-body file-body--${showing}`;
  // 읽기 전용 탭(t-16006)은 늘 이 길이다: 고칠 편집기를 짓지 않고, 고른 옛 판이 없으면 탭이
  // 든 글 자체가 본문이다.
  const snapshot = tab.artifact?.snapshot ?? (tab.readOnly ? { text: tab.text } : null);
  paintMdToolbar(view, tab, snapshot ? "snapshot" : showing);
  if (snapshot) {
    body.hidden = false;
    editor.hidden = true;
    if (showing === "markdown") {
      const inert = mdInertLinks;
      mdInertLinks = tab.readOnly === true;
      try {
        paintMarkdownView(body, snapshot.text);
      } finally {
        mdInertLinks = inert;
      }
    } else {
      const source = document.createElement("pre");
      source.textContent = snapshot.text;
      body.appendChild(source);
    }
  } else if (showing === "markdown") {
    paintMarkdownView(body, tab.text);
    paintMarkdownReviewTools(body, tab);
  } else if (showing === "csv") paintTable(body, tab.text, extensionOf(tab.path) === "tsv");
  else if (showing === "notebook") paintNotebook(body, tab.text);
  else if (showing === "mermaid") paintMermaid(body, tab.text);
  else paintEditor(view, tab);
  if (snapshot || showing !== "source") hideGitBlame(view);

  const mode = view.querySelector(".file-view-mode");
  mode.hidden = tab.mode === "text";
  mode.textContent = tab.raw ? t("file.rendered", "미리보기") : t("file.source", "원본");
  // Assigned rather than added: these nodes outlive the repaint, so a
  // listener added here would stack up one per view of the file.
  mode.onclick = () => {
    tab.raw = !tab.raw;
    paintFileView(tab);
  };
  // Same reason as the mode button: this surface is cloned for the second
  // leaf, and a clone carries no listeners.
  const reload = view.querySelector(".file-view-reload");
  reload.dataset.tip = t("file.reload", "디스크에서 다시 읽기");
  reload.onclick = () => {
    // 읽기 전용 탭은 디스크의 파일이 아니라 저장소가 읽어 준 글이라 다시 읽을 것이 없다.
    if (tab.readOnly) return;
    if (tab.artifact) {
      tab.artifact.snapshot = null;
      tab.artifact.version = null;
    }
    rereadFile(tab);
  };
  view.querySelector(".file-view-path").textContent = tab.path;
  // 갤러리에서 연 문서의 머리띠(t-3233 §5) — 다른 파일에는 서지 않는다. 머리의
  // 첫 줄로: 파일 뷰의 격자는 줄이 넷으로 못 박혀 있어(머리·찾기·툴바·몸)
  // 다섯째 줄을 세우기보다 머리가 두 줄로 접힌다. 머리띠는 이 파일이 지은
  // 노드라 마크업이 아닌 머리에게 묻는다.
  const head = view.querySelector(".file-view-head");
  let strip = head.querySelector(".artifact-strip");
  if (!tab.artifact) {
    strip?.remove();
  } else {
    if (!strip) {
      strip = artifactStripNode();
      head.prepend(strip);
    }
    paintArtifactStrip(strip, tab, (version) => {
      // A snapshot is a read-only view. The working file keeps its buffer,
      // stamp and undo history while an older version is on screen.
      if (version.path === tab.artifact.path) {
        tab.artifact.snapshot = null;
        if (stillShowing(tab)) paintFileView(tab);
        return;
      }
      // 보관 스냅샷은 이 앱의 데이터 폴더에 있어 어느 프로젝트의 문으로도 읽히지 않는다
      // (t-16006). 저장소에 번호로 묻는다 — 경로는 창이 보내지 않는다.
      invoke("artifact_document", { id: tab.artifact.id, version: version.n })
        .then((opened) => {
          if (tab.artifact?.version !== version.n) return;
          tab.artifact.snapshot = { text: opened.text, path: version.path };
          if (stillShowing(tab)) paintFileView(tab);
        })
        .catch((error) => showError(String(error)));
    });
  }
  paintSaveNote(tab);
  body.scrollTop = 0;
}

/* ---- 마크다운 서식 툴바 — Orca's RichMarkdownToolbar (1-g21) ----
 *
 * The original rides a tiptap document; our markdown surface edits the
 * SOURCE in CodeMirror, so every button is a text transform instead of a
 * rich-document command: block buttons rewrite the selected lines' prefixes,
 * inline buttons wrap or unwrap the selection. Buttons, order, grouping and
 * the 28px chrome are the original's, measured (RichMarkdownToolbar.tsx,
 * rich-markdown-editor.css). Active lamps follow the caret the way tiptap's
 * `isActive` does — the block from the caret's line, the inline marks from
 * what surrounds the caret. */

// 한 줄의 '블록'을 말하는 무늬들. 물을 때는 그 하나, 걷을 때는 아래 한 벌.
// todo가 ul보다 먼저다 — `- [ ]`는 글머리 목록의 무늬로도 읽히므로.
const MD_BLOCK_MARKS = {
  h1: /^#\s+/,
  h2: /^#{2}\s+/,
  h3: /^#{3}\s+/,
  h4: /^#{4}\s+/,
  h5: /^#{5}\s+/,
  todo: /^[-*+]\s+\[[ xX]\]\s+/,
  ul: /^[-*+]\s+(?!\[[ xX]\]\s)/,
  ol: /^\d+[.)]\s+/,
  quote: /^>\s?/,
};
// 어떤 블록이든 벗기는 한 벌 — 새 옷을 입히기 전에 서 있던 무늬를 걷는다.
const MD_ANY_BLOCK = /^(#{1,6}\s+|[-*+]\s+\[[ xX]\]\s+|[-*+]\s+|\d+[.)]\s+|>\s?)/;

function mdBlockPrefix(kind, index) {
  if (kind === "ol") return `${index + 1}. `;
  return {
    p: "", h1: "# ", h2: "## ", h3: "### ", h4: "#### ", h5: "##### ",
    ul: "- ", todo: "- [ ] ", quote: "> ",
  }[kind];
}

/* 고른 줄들이 전부 그 블록을 이미 입고 있으면 벗기고(→ 본문), 아니면
 * 입힌다 — tiptap의 toggle과 같은 판정, 소스 위에서. */
function mdToggleBlock(editor, kind) {
  const { state } = editor;
  const range = state.selection.main;
  const first = state.doc.lineAt(range.from).number;
  const last = state.doc.lineAt(range.to).number;
  const lines = [];
  for (let at = first; at <= last; at += 1) lines.push(state.doc.line(at));
  const asks = MD_BLOCK_MARKS[kind];
  const worn = kind !== "p" && lines.every((line) => asks.test(line.text));
  const changes = lines.map((line, index) => ({
    from: line.from,
    to: line.to,
    insert: (worn ? "" : mdBlockPrefix(kind, index)) + line.text.replace(MD_ANY_BLOCK, ""),
  }));
  editor.dispatch({ changes, userEvent: "input.format" });
  editor.focus();
}

const MD_INLINE_MARKS = { bold: "**", italic: "*", strike: "~~" };

/* 선택을 두른 표가 이미 서 있으면 걷고, 없으면 두른다. 빈 선택은 표 한 쌍을
 * 심고 캐럿을 그 사이에 둔다. 이탤릭의 `*` 하나가 볼드의 `**` 속을 제
 * 것으로 오판하지 않게, 바깥 판정은 두 겹을 먼저 살핀다. */
function mdToggleInline(editor, kind) {
  const mark = MD_INLINE_MARKS[kind];
  const width = mark.length;
  const { state } = editor;
  const range = state.selection.main;
  const picked = state.doc.sliceString(range.from, range.to);
  const before = state.doc.sliceString(Math.max(0, range.from - width), range.from);
  const after = state.doc.sliceString(range.to, Math.min(state.doc.length, range.to + width));
  const beyond = kind === "italic" &&
    state.doc.sliceString(Math.max(0, range.from - 2), range.from) === "**" &&
    state.doc.sliceString(range.to, Math.min(state.doc.length, range.to + 2)) === "**";
  if (picked.startsWith(mark) && picked.endsWith(mark) && picked.length >= width * 2) {
    // 표까지 집어 골랐다 — 안쪽만 남긴다.
    editor.dispatch({
      changes: { from: range.from, to: range.to, insert: picked.slice(width, picked.length - width) },
      userEvent: "input.format",
    });
  } else if (before === mark && after === mark && !beyond) {
    editor.dispatch({
      changes: [
        { from: range.from - width, to: range.from, insert: "" },
        { from: range.to, to: range.to + width, insert: "" },
      ],
      userEvent: "input.format",
    });
  } else {
    editor.dispatch({
      changes: { from: range.from, to: range.to, insert: mark + picked + mark },
      selection: { anchor: range.from + width, head: range.to + width },
      userEvent: "input.format",
    });
  }
  editor.focus();
}

/* Orca의 링크 버블·이미지 픽커 자리 — 소스 위에서는 마크다운 그 자체를 심고
 * 주소 자리를 골라 준다: 다음 타이핑이 곧 주소다. */
function mdInsertLink(editor, image) {
  const { state } = editor;
  const range = state.selection.main;
  const picked = state.doc.sliceString(range.from, range.to);
  const label = picked || (image ? "" : t("md.linkText", "링크 텍스트"));
  const lead = `${image ? "!" : ""}[${label}](`;
  const url = "https://";
  editor.dispatch({
    changes: { from: range.from, to: range.to, insert: `${lead}${url})` },
    selection: { anchor: range.from + lead.length, head: range.from + lead.length + url.length },
    userEvent: "input.format",
  });
  editor.focus();
}

/* 줄 중간에서 불려도 블록은 제 줄에서 시작한다 — 앞에 줄바꿈 하나. */
function mdBlockDoor(state, from) {
  return from === 0 || state.doc.sliceString(from - 1, from) === "\n" ? "" : "\n";
}

function mdInsertCodeBlock(editor) {
  const { state } = editor;
  const range = state.selection.main;
  const picked = state.doc.sliceString(range.from, range.to);
  const door = mdBlockDoor(state, range.from);
  editor.dispatch({
    changes: { from: range.from, to: range.to, insert: `${door}\`\`\`\n${picked}\n\`\`\`\n` },
    // 캐럿은 펜스 뒤 — 언어 이름이 서는 자리.
    selection: { anchor: range.from + door.length + 3 },
    userEvent: "input.format",
  });
  editor.focus();
}

/* Orca More 메뉴의 '접는 섹션'(tiptap details) — 마크다운이 접을 줄 아는
 * 유일한 말은 HTML의 details라, 소스에는 그 말 그대로 선다. */
function mdInsertDetails(editor) {
  const { state } = editor;
  const range = state.selection.main;
  const picked = state.doc.sliceString(range.from, range.to);
  const title = t("md.detailsTitle", "제목");
  const lead = `${mdBlockDoor(state, range.from)}<details>\n<summary>`;
  editor.dispatch({
    changes: { from: range.from, to: range.to, insert: `${lead}${title}</summary>\n\n${picked}\n</details>\n` },
    selection: { anchor: range.from + lead.length, head: range.from + lead.length + title.length },
    userEvent: "input.format",
  });
  editor.focus();
}

/* 버튼의 차림표 — Orca의 줄과 칸막이 그대로: ¶ H1 H2 H3 | B I S | 목록 셋 |
 * 인용 링크 이미지 ⋯. B·I·S는 원본처럼 글자다. */
function mdToolbarActs() {
  return [
    { act: "p", glyph: "pilcrow", label: t("md.body", "본문") },
    { act: "h1", glyph: "heading-1", label: t("md.h1", "제목 1") },
    { act: "h2", glyph: "heading-2", label: t("md.h2", "제목 2") },
    { act: "h3", glyph: "heading-3", label: t("md.h3", "제목 3") },
    null,
    { act: "bold", said: "B", label: t("md.bold", "굵게") },
    { act: "italic", said: "I", label: t("md.italic", "기울임") },
    { act: "strike", said: "S", label: t("md.strike", "취소선") },
    null,
    { act: "ul", glyph: "list", label: t("md.ul", "글머리 목록") },
    { act: "ol", glyph: "list-ordered", label: t("md.ol", "번호 목록") },
    { act: "todo", glyph: "list-todo", label: t("md.todo", "체크리스트") },
    null,
    { act: "quote", glyph: "quote", label: t("md.quote", "인용") },
    { act: "link", glyph: "link", label: t("md.link", "링크") },
    { act: "image", glyph: "image", label: t("md.image", "이미지") },
    { act: "more", glyph: "more", label: t("md.more", "다른 블록") },
  ];
}

function buildMdToolbar(host) {
  for (const row of mdToolbarActs()) {
    if (row === null) {
      const sep = document.createElement("div");
      sep.className = "md-toolbar-sep";
      host.appendChild(sep);
      continue;
    }
    const button = document.createElement("button");
    button.type = "button";
    button.className = "md-toolbar-button";
    button.dataset.act = row.act;
    button.dataset.tip = row.label;
    button.setAttribute("aria-label", row.label);
    if (row.glyph) button.innerHTML = icon(row.glyph);
    else button.textContent = row.said;
    host.appendChild(button);
  }
  // ⋯의 접이 — Orca 드롭다운의 넷: H4, H5, 코드 블록, 접는 섹션.
  const pop = document.createElement("div");
  pop.className = "md-more-pop";
  pop.hidden = true;
  for (const row of [
    { act: "h4", glyph: "heading-4", label: t("md.h4", "제목 4") },
    { act: "h5", glyph: "heading-5", label: t("md.h5", "제목 5") },
    { act: "codeblock", glyph: "code", label: t("md.codeBlock", "코드 블록") },
    { act: "details", glyph: "chevron", label: t("md.details", "접는 섹션") },
  ]) {
    const pick = document.createElement("button");
    pick.type = "button";
    pick.className = "note-pop-row md-more-row";
    pick.dataset.act = row.act;
    pick.innerHTML = icon(row.glyph);
    const name = document.createElement("span");
    name.className = "note-pop-name";
    name.textContent = row.label;
    pick.appendChild(name);
    pop.appendChild(pick);
  }
  host.appendChild(pop);
}

function runMdToolbarAct(view, tab, act, host) {
  const pop = host.querySelector(".md-more-pop");
  if (act === "more") {
    pop.hidden = !pop.hidden;
    return;
  }
  if (pop) pop.hidden = true;
  const editor = editorShowing(tab);
  if (!editor) return;
  if (act === "bold" || act === "italic" || act === "strike") mdToggleInline(editor, act);
  else if (act === "link") mdInsertLink(editor, false);
  else if (act === "image") mdInsertLink(editor, true);
  else if (act === "codeblock") mdInsertCodeBlock(editor);
  else if (act === "details") mdInsertDetails(editor);
  else mdToggleBlock(editor, act);
  paintMdToolbarActive(view);
}

/* 이 판의 툴바를 세운다 — 마크다운의 원본(편집) 면에서만. 버튼은 한 번
 * 지어지고(복제 판의 죽은 마크업 포함), 듣기는 매 그림마다 대입된다 —
 * 이 창의 모든 복제 표면과 같은 규칙. */
function paintMdToolbar(view, tab, showing) {
  const host = view.querySelector(".md-toolbar");
  if (!host) return;
  const held = tab.mode === "markdown" && showing === "source";
  host.hidden = !held;
  if (!held) return;
  if (host.childElementCount === 0) buildMdToolbar(host);
  host.onclick = (event) => {
    const button = event.target.closest?.(".md-toolbar-button, .md-more-row");
    if (button) runMdToolbarAct(view, tab, button.dataset.act, host);
  };
  // 포커스가 에디터에서 버튼으로 새지 않게 — 원본의 onMouseDown 그대로.
  host.onmousedown = (event) => event.preventDefault();
  paintMdToolbarActive(view);
}

/* tiptap의 isActive를 소스에서: 블록은 캐럿 줄의 무늬로, 인라인은 캐럿
 * 왼쪽에 홀수 번 선 표로 판정한다 — 정밀한 파서라기보다, 원본과 같은
 * 자리에서 켜지는 등이다. */
function paintMdToolbarActive(view) {
  const host = view.querySelector(".md-toolbar");
  if (!host || host.hidden || host.childElementCount === 0) return;
  const tab = tabs.find((one) => one.id === view.dataset.tab);
  const editor = tab && editorShowing(tab);
  if (!editor) return;
  const head = editor.state.selection.main.head;
  const line = editor.state.doc.lineAt(head);
  let block = "p";
  for (const [kind, asks] of Object.entries(MD_BLOCK_MARKS)) {
    if (asks.test(line.text)) {
      block = kind;
      break;
    }
  }
  const left = line.text.slice(0, head - line.from);
  const insideMark = (mark) => {
    const stood = mark === "*"
      ? left.replaceAll("**", "").split("*").length - 1
      : left.split(mark).length - 1;
    return stood % 2 === 1;
  };
  const on = {
    // ¶ 등은 없다 — 모든 본문 줄에서 켜져 있는 등은 등이 아니라 소음이고,
    // 원본도 ¶에는 불을 달지 않았다.
    h1: block === "h1", h2: block === "h2", h3: block === "h3",
    ul: block === "ul", ol: block === "ol", todo: block === "todo",
    quote: block === "quote",
    bold: insideMark("**"), italic: insideMark("*"), strike: insideMark("~~"),
  };
  for (const button of host.querySelectorAll(".md-toolbar-button")) {
    button.classList.toggle("is-active", on[button.dataset.act] === true);
  }
}

// 바깥 클릭이 ⋯의 접이를 닫는다 — 팔레트의 dismissable과 같은 판정을 이
// 작은 접이 하나가 통째로 빌릴 이유는 없어서, 한 줄로.
document.addEventListener("pointerdown", (event) => {
  if (event.target.closest?.(".md-toolbar")) return;
  for (const pop of document.querySelectorAll(".md-more-pop:not([hidden])")) pop.hidden = true;
});

/* ---- the editor ----
 *
 * Orca's `EditorPanel` spot, and now the same working surface it has.
 *
 * WHAT ORCA ACTUALLY RUNS, measured off `asar-1.4.164` rather than assumed:
 * Monaco 0.55.1, 15 MB of editor on disk, +22 MB of main-thread heap, five
 * worker kinds — including an 11 MB TypeScript 5.9.3 isolate that starts for
 * every `.ts` tab. And with all of that: `defineTheme` is called zero times,
 * `MonacoLspClient` is bundled and never constructed, `setDiagnosticsOptions`
 * turns off all three diagnostic channels, `setExtraLibs` is never called, and
 * the minimap is off by default. What the person actually gets is syntax
 * highlighting, find and replace, folding, multi-cursor, bracket matching and
 * an external-change banner.
 *
 * That list is exactly what `ui/vendor/cm6.js` does, in 1.38 MB on one thread
 * with no worker and no `blob:` URL — so the CSP stayed `default-src 'self'`.
 * The optional minimap below reads this same CodeMirror document and scroll
 * owner. It is sampled to a fixed ceiling instead of introducing another
 * editor model, worker or runtime dependency.
 *
 * WHAT DID NOT CHANGE is the model underneath. The tab still holds `draft`,
 * which starts as what was read and is what gets written, and `text` still
 * holds the last thing that was on disk — so "has this changed" is still a
 * comparison rather than a flag somebody has to remember to clear. Every
 * keystroke in CodeMirror is copied back into `draft`, which is what keeps
 * `isDirty`, the strip's mark, ⌘S and the restored-draft record all reading
 * the same one fact.
 *
 * ONE EDITOR PER LEAF, not per tab — the same rule the file surface itself
 * follows. What is per TAB is the document STATE: switching away parks a
 * tab's `EditorState` on the tab and switching back hands it straight to the
 * leaf, so the undo stack, the selection and the fold state survive a tab
 * switch. That is the one place we are ahead of the textarea this replaces,
 * which lost all three every time (`input.value` re-assignment). */

/* The ramp, as a highlight style. Every colour is a `var()` into
 * `ui/tokens.css`, so the treatment switch repaints the editor with the rest
 * of the window and there is no second theme table to keep in step. Orca
 * picks `vs-dark` or `vs` with a boolean and paints its chrome to match
 * Monaco; this goes the other way. */
let editorHighlight = null;

function editorHighlightStyle() {
  if (editorHighlight) return editorHighlight;
  const { HighlightStyle, tags } = window.CM6;
  editorHighlight = HighlightStyle.define([
    {
      tag: [
        tags.keyword,
        tags.controlKeyword,
        tags.definitionKeyword,
        tags.moduleKeyword,
        tags.operatorKeyword,
        tags.modifier,
        tags.self,
        tags.null,
      ],
      color: "var(--syntax-keyword)",
    },
    {
      tag: [tags.string, tags.special(tags.string), tags.regexp, tags.character],
      color: "var(--syntax-string)",
    },
    { tag: [tags.number, tags.integer, tags.float, tags.bool], color: "var(--syntax-number)" },
    {
      tag: [tags.comment, tags.lineComment, tags.blockComment, tags.docComment],
      color: "var(--syntax-comment)",
      fontStyle: "italic",
    },
    {
      tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.macroName],
      color: "var(--syntax-function)",
    },
    {
      tag: [tags.typeName, tags.className, tags.namespace, tags.definition(tags.typeName)],
      color: "var(--syntax-type)",
    },
    {
      tag: [tags.variableName, tags.propertyName, tags.definition(tags.variableName)],
      color: "var(--syntax-variable)",
    },
    {
      tag: [tags.constant(tags.variableName), tags.standard(tags.variableName), tags.atom],
      color: "var(--syntax-constant)",
    },
    { tag: [tags.operator, tags.derefOperator, tags.compareOperator], color: "var(--syntax-operator)" },
    { tag: [tags.punctuation, tags.separator, tags.bracket], color: "var(--syntax-punctuation)" },
    { tag: [tags.tagName, tags.angleBracket], color: "var(--syntax-tag)" },
    { tag: [tags.attributeName, tags.attributeValue], color: "var(--syntax-attribute)" },
    { tag: [tags.meta, tags.annotation, tags.processingInstruction], color: "var(--syntax-meta)" },
    { tag: [tags.link, tags.url], color: "var(--syntax-link)", textDecoration: "underline" },
    { tag: tags.heading, color: "var(--syntax-function)", fontWeight: "600" },
    { tag: tags.emphasis, fontStyle: "italic" },
    { tag: tags.strong, fontWeight: "600" },
    { tag: tags.strikethrough, textDecoration: "line-through" },
    { tag: tags.invalid, color: "var(--syntax-invalid)" },
    // A diff's added and removed lines — the editor's `.diff` and a
    // conversation's diff fence alike (t-22095).
    { tag: tags.inserted, color: "var(--syntax-inserted)" },
    { tag: tags.deleted, color: "var(--syntax-deleted)" },
  ]);
  return editorHighlight;
}

/* The editor's furniture, in the same currency. Written here rather than in
 * `ui/shell.css` because CodeMirror's own base rules are injected at runtime
 * and a stylesheet rule would have to out-specify them by hand; a theme
 * extension is placed after them by construction. */
let editorTheme = null;

function editorThemeExtension() {
  if (editorTheme) return editorTheme;
  editorTheme = window.CM6.EditorView.theme({
    "&": {
      height: "100%",
      backgroundColor: "var(--editor-surface)",
      color: "var(--ink-chalk)",
      // The terminal's own text size plus the persisted ⌘± level — Orca's
      // editor base IS terminalFontSize (editor-font-zoom.ts:21,
      // useIpcEvents.ts:3164), one setting for every monospace surface.
      // The token stands in only until the first settings snapshot lands.
      fontSize: "var(--editor-font-size, var(--text-xs))",
    },
    ".cm-scroller": {
      fontFamily: "var(--editor-font-family, var(--font-mono-system))",
      lineHeight: "1.5",
    },
    ".cm-content": { padding: "var(--space-3) 0", caretColor: "var(--editor-cursor)" },
    ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--editor-cursor)" },
    // One colour on every layer CodeMirror paints a selection with, and the
    // focused selector is shaped to WIN. CodeMirror's base theme paints its
    // stock focused colour on `&light.cm-focused > .cm-scroller >
    // .cm-selectionLayer .cm-selectionBackground` (#d7d4f0) — with `&light`
    // expanding to its light class, five classes deep. Our old
    // `&.cm-focused .cm-selectionBackground` was three, and a shorter
    // selector loses on specificity whatever its order: the visible selection
    // in a dark window was CodeMirror's pale lavender for months while our
    // token sat unapplied (adversarial probe 2026-09-09, `editor-selection.mjs`).
    // Mirroring the base theme's exact chain ties it at five, and a user theme
    // is mounted after the base theme, so the tie is ours. (`&light`/`&dark`
    // are base-theme-only placeholders — a user theme may not name them.) The
    // `::selection` pair below is what the browser paints over the glyphs on
    // top of these layers.
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
      backgroundColor: "var(--editor-selection)",
    },
    ".cm-content ::selection, .cm-line ::selection": {
      backgroundColor: "var(--editor-selection)",
      // The solid selection carries the terminal's own selection foreground,
      // so selected prose stays legible the way Codex CLI's does.
      color: "var(--term-selection-fg)",
    },
    ".cm-activeLine": { backgroundColor: "var(--editor-line-band)" },
    ".cm-gutters": {
      backgroundColor: "var(--editor-surface)",
      color: "var(--editor-gutter-ink)",
      border: "0",
      borderRight: "var(--rule-width) solid var(--edge-rule)",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "var(--editor-line-band)",
      color: "var(--editor-gutter-ink-active)",
    },
    ".cm-foldGutter .cm-gutterElement": { color: "var(--editor-fold-ink)", cursor: "pointer" },
    ".cm-foldPlaceholder": {
      padding: "0 var(--space-2)",
      border: "var(--rule-width) solid var(--edge-rule)",
      borderRadius: "var(--radius-sm)",
      background: "var(--surface-raised)",
      color: "var(--ink-mist)",
    },
    // An outline rather than a fill: a filled bracket at the caret reads as a
    // selection, and there is already one of those on screen.
    "&.cm-focused .cm-matchingBracket, .cm-matchingBracket": {
      backgroundColor: "transparent",
      outline: "var(--rule-width) solid var(--editor-bracket)",
    },
    "&.cm-focused .cm-nonmatchingBracket, .cm-nonmatchingBracket": {
      backgroundColor: "transparent",
      outline: "var(--rule-width) solid var(--syntax-invalid)",
    },
    // The find bar's own colours, and they are the window's existing search
    // pair rather than a new one — `--markdown-search-match` already means
    // "a hit" everywhere else this window shows one.
    ".cm-selectionMatch": {
      backgroundColor: "color-mix(in srgb, var(--markdown-search-match) 26%, transparent)",
    },
    ".cm-searchMatch": {
      backgroundColor: "color-mix(in srgb, var(--markdown-search-match) 26%, transparent)",
    },
    ".cm-searchMatch.cm-searchMatch-selected": {
      backgroundColor: "color-mix(in srgb, var(--markdown-search-match-active) 40%, transparent)",
    },
    ".cm-tooltip": {
      border: "var(--rule-width) solid var(--edge-rule)",
      borderRadius: "var(--radius-sm)",
      background: "var(--surface-raised)",
      color: "var(--ink-chalk)",
      fontFamily: "var(--font-ui)",
      fontSize: "var(--text-2xs)",
    },
    ".cm-tooltip-autocomplete > ul > li[aria-selected]": {
      background: "var(--row-selected)",
      color: "var(--ink-chalk)",
    },
  });
  return editorTheme;
}

let editorWrapCompartment = null;
let diffWrapCompartment = null;
function editorWrapCompartmentOf() {
  return (editorWrapCompartment ??= new window.CM6.Compartment());
}
function diffWrapCompartmentOf() {
  return (diffWrapCompartment ??= new window.CM6.Compartment());
}
let editingPrefs = null;
let editingPrefsSpec = null;
let systemFontSuggestions = [];
let systemFontSuggestionsPromise = null;

/* CodeMirror deliberately renders plain document text rather than anchors.
 * Find only the http(s) token under a primary-modifier click; the setting's
 * Shift rule is then decided by `routeHttpLink`, not duplicated here. */
function editorHttpLinkAt(view, event) {
  if (!hasPrimaryModifier(event)) return null;
  const position = view.posAtCoords({ x: event.clientX, y: event.clientY });
  if (position === null) return null;
  const line = view.state.doc.lineAt(position);
  const offset = position - line.from;
  const links = /\bhttps?:\/\/[^\s<>"'\x60]+/gi;
  for (let match = links.exec(line.text); match !== null; match = links.exec(line.text)) {
    const href = match[0].replace(/[\])},.;!?]+$/, "");
    if (offset >= match.index && offset < match.index + href.length) return href;
  }
  return null;
}

/* What every document is opened with. The language is baked into the state
 * rather than swapped through a compartment, because a state is built per tab
 * anyway — a compartment would be a second way to say the same thing. */
function editorExtensions(tab) {
  const CM = window.CM6;
  return [
    CM.lineNumbers(),
    CM.highlightActiveLineGutter(),
    CM.highlightActiveLine(),
    CM.highlightSpecialChars(),
    CM.foldGutter(),
    CM.history(),
    CM.drawSelection(),
    CM.dropCursor(),
    CM.rectangularSelection(),
    CM.crosshairCursor(),
    CM.indentOnInput(),
    CM.bracketMatching(),
    CM.closeBrackets(),
    CM.autocompletion(),
    CM.highlightSelectionMatches(),
    CM.search(),
    findWash().field,
    // Multi-cursor, which is one facet and a modifier-click away rather than
    // a feature: Orca gets it from Monaco's standalone contributions, we get
    // it from here.
    CM.EditorState.allowMultipleSelections.of(true),
    // Orca's file editor defaults `editorWordWrap` to ON (`=== false ? "off"
    // : "on"`), and the textarea this replaces was pinned `wrap="off"` — a
    // long line meant a horizontal scrollbar under every other line.
    editorWrapCompartmentOf().of(editingPrefs?.editor_word_wrap ? CM.EditorView.lineWrapping : []),
    // Words already in the file, which is the only completion source with
    // nothing behind it. Worth saying plainly: Orca's is bigger on paper and
    // barely bigger in practice — its TypeScript worker is never given a
    // tsconfig or a node_modules (`setExtraLibs` call count: zero), so it
    // completes from `lib.d.ts` and the one open file.
    CM.EditorState.languageData.of(() => [{ autocomplete: CM.completeAnyWord }]),
    // NOT `searchKeymap`. ⌘F belongs to this window's own chord table, which
    // opens the bar below; binding it here as well would open CodeMirror's
    // panel AND our bar on one keystroke.
    // 마크다운의 세 화음 — 문서에는 서식이고 코드에는 없는 말이라 여기서만.
    tab.mode === "markdown"
      ? CM.keymap.of([
          { key: "Mod-b", run: (editor) => (mdToggleInline(editor, "bold"), true) },
          { key: "Mod-i", run: (editor) => (mdToggleInline(editor, "italic"), true) },
          { key: "Mod-Shift-x", run: (editor) => (mdToggleInline(editor, "strike"), true) },
        ])
      : [],
    CM.keymap.of([
      ...CM.closeBracketsKeymap,
      ...CM.defaultKeymap,
      ...CM.historyKeymap,
      ...CM.foldKeymap,
      ...CM.completionKeymap,
      CM.indentWithTab,
    ]),
    editorThemeExtension(),
    CM.syntaxHighlighting(editorHighlightStyle()),
    // Nothing claims this extension — a plain-text file, and every file whose
    // extension is not in the vendor's table.
    window.CM6.languageFor(tab.path) ?? [],
    CM.EditorView.domEventHandlers({
      click(event, view) {
        const href = editorHttpLinkAt(view, event);
        if (href === null) return false;
        event.preventDefault();
        routeHttpLink(href, event);
        return true;
      },
    }),
    CM.EditorView.updateListener.of(onEditorUpdate),
  ];
}

/* The live editors, one per split leaf, keyed by the leaf the way every other
 * per-leaf surface in this window is. `showing` is the id of the tab whose
 * document is mounted right now, which is how an update knows whose typing it
 * is carrying. */
const editorViews = new Map();

/* Orca's minimap is a file-editor overview, not a second document model. This
 * controller reads the mounted CodeMirror state and its one scroll owner. The
 * trace is sampled to a fixed ceiling so a generated file cannot turn one
 * preference into thousands of DOM nodes or unbounded paint work. */
const EDITOR_MINIMAP_MAX_SAMPLES = 320;
const EDITOR_MINIMAP_COLUMNS = 80;
const EDITOR_MINIMAP_INDENT_COLUMNS = 12;
const EDITOR_MINIMAP_TAB_COLUMNS = 2;
const EDITOR_MINIMAP_KEY_STEP = 0.1;

function editorMinimapLineGeometry(text) {
  let first = 0;
  let indent = 0;
  while (first < text.length && (text[first] === " " || text[first] === "\t")) {
    indent += text[first] === "\t" ? EDITOR_MINIMAP_TAB_COLUMNS : 1;
    first += 1;
  }
  const content = text.slice(first).trimEnd();
  if (!content) return null;
  const x = Math.min(EDITOR_MINIMAP_INDENT_COLUMNS, indent);
  const width = Math.max(2, Math.min(EDITOR_MINIMAP_COLUMNS - x, content.length));
  return { x, width };
}

function refreshEditorMinimapViewport(held) {
  const minimap = held?.minimap;
  if (!minimap || minimap.root.hidden) return;
  const scroller = held.editor.scrollDOM;
  const scrollHeight = Math.max(scroller.clientHeight, scroller.scrollHeight);
  const maximum = Math.max(0, scrollHeight - scroller.clientHeight);
  const height = scrollHeight > 0 ? Math.min(1, scroller.clientHeight / scrollHeight) : 1;
  const travel = 1 - height;
  const top = maximum > 0 ? (scroller.scrollTop / maximum) * travel : 0;
  minimap.window.style.top = `${top * 100}%`;
  minimap.window.style.height = `${height * 100}%`;
  minimap.root.setAttribute("aria-valuemax", String(Math.round(maximum)));
  minimap.root.setAttribute("aria-valuenow", String(Math.round(scroller.scrollTop)));
}

function refreshEditorMinimapDocument(held) {
  const minimap = held?.minimap;
  if (!minimap || minimap.root.hidden) return;
  const document = held.editor.state.doc;
  const samples = Math.min(document.lines, EDITOR_MINIMAP_MAX_SAMPLES);
  const commands = [];
  for (let index = 0; index < samples; index += 1) {
    const lineNumber = Math.min(
      document.lines,
      Math.floor((index * document.lines) / Math.max(1, samples)) + 1,
    );
    const geometry = editorMinimapLineGeometry(document.line(lineNumber).text);
    if (geometry) commands.push(`M${geometry.x} ${index + 0.5}h${geometry.width}`);
  }
  minimap.svg.setAttribute("viewBox", `0 0 ${EDITOR_MINIMAP_COLUMNS} ${Math.max(1, samples)}`);
  minimap.trace.setAttribute("d", commands.join(""));
  refreshEditorMinimapViewport(held);
}

function seekEditorMinimap(held, clientY) {
  const minimap = held?.minimap;
  if (!minimap) return;
  const bounds = minimap.root.getBoundingClientRect();
  if (bounds.height <= 0) return;
  const ratio = Math.min(1, Math.max(0, (clientY - bounds.top) / bounds.height));
  const scroller = held.editor.scrollDOM;
  scroller.scrollTop = ratio * Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  refreshEditorMinimapViewport(held);
}

function createEditorMinimap(held, host) {
  const namespace = "http://www.w3.org/2000/svg";
  const root = document.createElement("div");
  root.className = "file-minimap";
  root.tabIndex = 0;
  root.setAttribute("role", "scrollbar");
  root.setAttribute("aria-orientation", "vertical");
  root.setAttribute("aria-valuemin", "0");

  const svg = document.createElementNS(namespace, "svg");
  svg.classList.add("file-minimap-code");
  svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("aria-hidden", "true");
  const trace = document.createElementNS(namespace, "path");
  trace.classList.add("file-minimap-trace");
  svg.appendChild(trace);
  const viewport = document.createElement("span");
  viewport.className = "file-minimap-window";
  viewport.setAttribute("aria-hidden", "true");
  root.append(svg, viewport);

  held.minimap = { root, svg, trace, window: viewport, pointer: null, resize: null };
  root.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    held.minimap.pointer = event.pointerId;
    root.setPointerCapture?.(event.pointerId);
    root.focus({ preventScroll: true });
    seekEditorMinimap(held, event.clientY);
  });
  root.addEventListener("pointermove", (event) => {
    if (held.minimap?.pointer === event.pointerId) seekEditorMinimap(held, event.clientY);
  });
  const finishPointer = (event) => {
    if (held.minimap?.pointer !== event.pointerId) return;
    held.minimap.pointer = null;
    if (root.hasPointerCapture?.(event.pointerId)) root.releasePointerCapture(event.pointerId);
  };
  root.addEventListener("pointerup", finishPointer);
  root.addEventListener("pointercancel", finishPointer);
  root.addEventListener("keydown", (event) => {
    const scroller = held.editor.scrollDOM;
    const maximum = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    const smallStep = Math.max(1, scroller.clientHeight * EDITOR_MINIMAP_KEY_STEP);
    let next = null;
    if (event.key === "ArrowUp") next = scroller.scrollTop - smallStep;
    else if (event.key === "ArrowDown") next = scroller.scrollTop + smallStep;
    else if (event.key === "PageUp") next = scroller.scrollTop - scroller.clientHeight;
    else if (event.key === "PageDown") next = scroller.scrollTop + scroller.clientHeight;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = maximum;
    if (next === null) return;
    event.preventDefault();
    scroller.scrollTop = Math.min(maximum, Math.max(0, next));
    refreshEditorMinimapViewport(held);
  });

  host.appendChild(root);
  held.minimap.resize = new ResizeObserver(() => refreshEditorMinimapViewport(held));
  held.minimap.resize.observe(host);
}

function syncEditorMinimap(held) {
  const host = held?.editor.dom.parentElement;
  if (!host?.classList.contains("file-edit")) return;
  const enabled = editingPrefs?.editor_minimap_enabled === true;
  if (enabled && !held.minimap) createEditorMinimap(held, host);
  host.classList.toggle("has-minimap", enabled);
  if (!held.minimap) return;
  held.minimap.root.hidden = !enabled;
  held.minimap.root.setAttribute("aria-label", t("settings.editing.minimap", "미니맵"));
  if (enabled) refreshEditorMinimapDocument(held);
}

function editorEntryOf(view) {
  for (const held of editorViews.values()) if (held.editor === view) return held;
  return null;
}

/* The editor in front of this tab, or null when the tab is not the one its
 * leaf is showing. Every caller that wants a caret, a scroll position or a
 * search has to ask this rather than reach for a leaf's editor directly:
 * a background tab's leaf is showing somebody else's document. */
function editorShowing(tab) {
  const held = editorViews.get(tab?.pane);
  return held && held.showing === tab.id ? held.editor : null;
}

/* Browser spelling belongs only to Markdown documents. CodeMirror owns one
 * contenteditable node per visible leaf, so the preference follows the tab
 * seated in that leaf instead of becoming a blanket attribute on every file
 * editor. This is the native browser/OS checker Orca enables in its rich
 * Markdown editor; no dictionary or second spellchecking engine lives here. */
function syncMarkdownSpellcheck(held) {
  if (!held) return;
  const tab = tabs.find((one) => one.id === held.showing);
  const enabled =
    tab?.kind === "file" &&
    tab.mode === "markdown" &&
    editingPrefs?.rich_markdown_spellcheck_enabled !== false;
  held.editor.contentDOM.setAttribute("spellcheck", enabled ? "true" : "false");
}

/* A leaf folded away. The element is about to be removed from the stage, and
 * an EditorView that is dropped without `destroy()` leaves its DOM listeners
 * and its measure loop behind — the exact shape of leak `dropTermView` exists
 * to prevent for shells. */
function dropEditorView(group) {
  const held = editorViews.get(group);
  if (!held) return;
  held.minimap?.resize?.disconnect();
  held.minimap?.root.remove();
  held.editor.destroy();
  editorViews.delete(group);
}

function editorStateFor(tab) {
  const CM = window.CM6;
  const seen = scrollCache.get(scrollKeyOf(tab));
  // Clamped: the file on disk may be shorter than it was when the eye was
  // last here, and a selection past the end throws rather than degrading.
  const at = Math.min(seen?.caret ?? 0, tab.draft.length);
  return CM.EditorState.create({
    doc: tab.draft,
    selection: { anchor: at },
    extensions: editorExtensions(tab),
  });
}

/* One debounce owner for both editable document surfaces. A timer belongs to
 * the tab, not the mounted editor: background tabs keep their draft and a
 * split switching surfaces must not move the pending write to another file. */
function cancelAutoSave(tab) {
  if (!tab) return;
  tab.autoSaveGeneration = (tab.autoSaveGeneration ?? 0) + 1;
  if (tab.autoSaveTimer != null) window.clearTimeout(tab.autoSaveTimer);
  tab.autoSaveTimer = null;
}

// A recovered draft was written against an older version of the file.
// Only a fresh edit or an explicit save may replace the text just read.
function protectRecoveredDraft(tab) {
  if (!tab.gone && !isDirty(tab)) return;
  tab.raw = true;
  tab.preview = false;
  tab.recoveredDraft = true;
}

function canAutoSave(tab) {
  return editingPrefs?.editor_auto_save === true &&
    tabs.includes(tab) &&
    (tab.kind === "file" || (tab.kind === "diff" && tab.version != null)) &&
    isDirty(tab) &&
    !tab.recoveredDraft &&
    !tab.stale &&
    !tab.gone;
}

async function runAutoSave(tab, generation) {
  // A manual save already in flight owns the optimistic file version. Wait
  // for its exact answer, then decide again from the current draft instead of
  // racing it with the old version.
  while (tab.saveInFlight) await tab.saveInFlight;
  if (tab.autoSaveGeneration !== generation || !canAutoSave(tab)) return;
  await saveFile(tab);
}

function scheduleAutoSave(tab) {
  cancelAutoSave(tab);
  if (!canAutoSave(tab)) return;
  const delay = editingPrefs.editor_auto_save_delay_ms;
  if (!Number.isInteger(delay)) return;
  const generation = tab.autoSaveGeneration;
  const timer = window.setTimeout(() => {
    if (tab.autoSaveTimer === timer) tab.autoSaveTimer = null;
    void runAutoSave(tab, generation);
  }, delay);
  tab.autoSaveTimer = timer;
}

function rescheduleAutoSaves() {
  for (const tab of tabs) scheduleAutoSave(tab);
}

/* Everything one keystroke has to move. Split out of the update handler
 * because a save, a reload and a restore all arrive as document changes too,
 * and only this one is the person. */
function editorTyped(tab, typed) {
  const was = isDirty(tab);
  pendingPaneVisits.get(tab.worktree)?.edited.add(tab.id);
  tab.recoveredDraft = false;
  tab.draft = typed;
  tab.saved = false;
  // Typing is the strongest possible claim on a tab: a glance the person
  // is editing stopped being a glance (Orca's `markFileDirty` clears
  // `isPreview`, I18nProvider:73000) — and a preview that stayed one would
  // be REPLACED by the next glance, typing and all.
  const glanced = tab.preview;
  if (glanced) tab.preview = false;
  persistStageLayouts({ deferred: true, worktree: tab.worktree });
  paintSaveNote(tab);
  scheduleAutoSave(tab);
  // The strip carries the mark, so it is redrawn when the mark appears or
  // goes — not on every keystroke, which would rebuild it per character.
  if (was !== isDirty(tab) || glanced) renderTabs();
}

const MAX_GIT_BLAME_CACHE = 64;
const gitBlameCache = new Map();
const gitBlameInFlight = new Map();

function getGitBlameCache(path) {
  if (!gitBlameCache.has(path)) return undefined;
  const held = gitBlameCache.get(path);
  gitBlameCache.delete(path);
  gitBlameCache.set(path, held);
  return held;
}

function setGitBlameCache(path, value) {
  if (gitBlameCache.has(path)) gitBlameCache.delete(path);
  while (gitBlameCache.size >= MAX_GIT_BLAME_CACHE) {
    const oldest = gitBlameCache.keys().next().value;
    if (oldest === undefined) break;
    gitBlameCache.delete(oldest);
  }
  gitBlameCache.set(path, value);
}

function dropGitBlameCache(path) {
  if (!path) return;
  gitBlameCache.delete(path);
}

function ensureBlamePill(view) {
  const head = view?.querySelector(".file-view-head");
  if (!head) return null;
  let pill = head.querySelector(".file-view-blame");
  if (!pill) {
    pill = document.createElement("span");
    pill.className = "file-view-blame";
    pill.hidden = true;
    pill.setAttribute("role", "button");
    pill.tabIndex = 0;
    const note = head.querySelector(".file-view-note");
    if (note) head.insertBefore(pill, note);
    else head.appendChild(pill);
  }
  pill.onclick = () => {
    const tab = tabs.find((one) => one.id === view.dataset.tab);
    if (tab) void onBlamePillClick(tab, pill);
  };
  pill.onkeydown = (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      pill.click();
    }
  };
  return pill;
}

function hideGitBlame(view) {
  const pill = view?.querySelector(".file-view-blame");
  if (pill) {
    pill.hidden = true;
    pill.textContent = "";
    delete pill.dataset.tip;
    delete pill.dataset.shortOid;
  }
}

function formatBlameTitle(commit) {
  if (commit.uncommitted) return t("doc.blame.uncommitted", "커밋 전");
  const shortOid = (commit.oid ?? "").slice(0, 7);
  const who = commit.authorMail
    ? `${commit.author} <${commit.authorMail}>`
    : commit.author;
  let when = "";
  if (Number.isFinite(commit.authorTime) && commit.authorTime > 0) {
    const date = new Date(commit.authorTime * 1000);
    if (!Number.isNaN(date.getTime())) when = date.toISOString().slice(0, 10);
  }
  const head = [who, shortOid, when].filter(Boolean).join(" · ");
  return commit.summary ? `${head}\n${commit.summary}` : head;
}

function paintGitBlameForEditor(editor, tab, viewOverride = null) {
  const view = viewOverride ?? editor?.dom?.closest(".file-view");
  if (!view) return;
  if (!tab || tab.kind !== "file" || tab.readOnly || tab.gone || isDirty(tab)) {
    hideGitBlame(view);
    return;
  }
  const blame = getGitBlameCache(tab.path);
  if (!blame || !Array.isArray(blame.lineCommits) || !Array.isArray(blame.commits)) {
    hideGitBlame(view);
    return;
  }
  const line = editor.state.doc.lineAt(editor.state.selection.main.head).number;
  const commitIdx = blame.lineCommits[line - 1];
  const commit = commitIdx == null ? null : blame.commits[commitIdx];
  if (!commit) {
    hideGitBlame(view);
    return;
  }
  const pill = ensureBlamePill(view);
  if (!pill) return;
  if (commit.uncommitted) {
    pill.textContent = t("doc.blame.uncommitted", "커밋 전");
    pill.dataset.tip = pill.textContent;
    delete pill.dataset.shortOid;
  } else {
    const shortOid = (commit.oid ?? "").slice(0, 7);
    pill.textContent = [commit.author, shortOid, commit.summary].filter(Boolean).join(" · ");
    pill.dataset.tip = formatBlameTitle(commit);
    pill.dataset.shortOid = shortOid;
  }
  pill.hidden = false;
}

async function onBlamePillClick(tab, pill) {
  const shortOid = pill.dataset.shortOid;
  if (shortOid) {
    const copied = await clipboardText.write(shortOid);
    if (!copied) return;
    pill.textContent = t("doc.blame.copied", "SHA 복사됨");
    window.setTimeout(() => {
      if (!stillShowing(tab)) return;
      const editor = editorShowing(tab);
      if (editor) paintGitBlameForEditor(editor, tab);
    }, 1200);
    return;
  }
  await fetchGitBlame(tab, { force: true });
}

function fetchGitBlame(tab, { force = false } = {}) {
  if (!tab || tab.kind !== "file" || tab.readOnly || tab.gone || !tab.path || isDirty(tab)) {
    return Promise.resolve();
  }
  const path = tab.path;
  if (!force && gitBlameInFlight.has(path)) {
    return gitBlameInFlight.get(path);
  }
  const cached = force ? null : getGitBlameCache(path);
  const pending = invoke("scm_git_blame", {
    path,
    knownHeadOid: cached?.headOid ?? null,
  })
    .then((result) => {
      if (result?.kind === "ready") {
        if (!tabs.some((one) => one.kind === "file" && one.path === path)) return;
        setGitBlameCache(path, {
          headOid: result.headOid,
          commits: result.commits ?? [],
          lineCommits: result.lineCommits ?? [],
        });
      } else if (result?.kind === "unchanged") {
        // Keep existing cached blame data.
      } else {
        gitBlameCache.delete(path);
      }
    })
    .catch(() => {
      gitBlameCache.delete(path);
    })
    .finally(() => {
      if (gitBlameInFlight.get(path) === pending) {
        gitBlameInFlight.delete(path);
      }
      const current = tabs.find((one) => one.id === tab.id);
      if (!current || !stillShowing(current)) return;
      const view = docHost(current.pane, "file");
      const showing = current.mode !== "text" && !current.raw ? current.mode : "source";
      const snapshot = current.artifact?.snapshot ?? (current.readOnly ? { text: current.text } : null);
      if (snapshot || showing !== "source") {
        hideGitBlame(view);
        return;
      }
      const held = editorViews.get(current.pane);
      if (held && held.showing === current.id) {
        paintGitBlameForEditor(held.editor, current, view);
      }
    });
  gitBlameInFlight.set(path, pending);
  return pending;
}

function onEditorUpdate(update) {
  const held = editorEntryOf(update.view);
  const owner = held && tabs.find((tab) => tab.id === held.showing);
  if (!owner) return;
  if (update.docChanged) {
    const typed = update.state.doc.toString();
    // The document was just MADE equal to the draft — a re-read landing, or a
    // tab being seated. Nothing was typed, so nothing is marked: recording it
    // would clear the "저장했습니다" note on the save that just wrote it.
    if (typed !== owner.draft) editorTyped(owner, typed);
    // The draft and the mounted document are now the same string, by
    // reference. `paintEditor` compares them to decide whether something
    // OUTSIDE the editor moved the draft underneath it, and that comparison
    // is what this assignment keeps honest.
    owner.cmText = owner.draft;
    refreshEditorMinimapDocument(held);
  }
  if (update.docChanged || update.selectionSet) {
    rememberEditorPlace(update.view, owner);
    paintGitBlameForEditor(update.view, owner);
  }
  // 마크다운 툴바의 등은 캐럿을 따라다닌다 — 켜져 있을 때만 잰다.
  if ((update.docChanged || update.selectionSet) && owner.mode === "markdown") {
    const view = held.editor.dom.closest(".file-view");
    if (view) paintMdToolbarActive(view);
  }
}

/* Where the eye is in this document, recorded as it moves.
 *
 * Not captured at the switch: the leaf's editor is shared between tabs, and by
 * the time a switch repaints it is already showing the next document.
 *
 * A LINE, not a pixel, and the difference is not pedantry — it is what makes
 * the restore land. A pixel is a number in a coordinate space CodeMirror has
 * not finished measuring: seat a document at scroll 140 and the measure pass
 * re-anchors it to 168, so the eye comes back two lines below where it left.
 * A document offset survives the measure, the window being resized and the
 * text getting bigger, because the thing being remembered is the line the
 * person was reading. */
function rememberEditorPlace(editor, tab) {
  const block = editor.lineBlockAtHeight(editor.scrollDOM.scrollTop);
  cacheScroll(scrollKeyOf(tab), {
    at: block.from,
    caret: editor.state.selection.main.head,
  });
}

/* And put it back, one frame after the document is seated.
 *
 * The frame is not a guess, it is the measurement. A newly seated document has
 * ESTIMATED line heights until CodeMirror lays it out: measured on this
 * window, a 200-line file reported a 2,982px scroll height at the moment it
 * was seated and 3,642px one frame later. A scroll target worked out against
 * the first number is worked out against a document that does not exist, which
 * is why every attempt to do this synchronously — assigning `scrollTop`,
 * asking for a measure, dispatching the effect — left the file at its top.
 *
 * The guard is the same one every deferred repaint in this window carries: a
 * frame is long enough for the person to have switched tabs, and scrolling
 * then would move a document they are no longer looking at. */
function restoreEditorPlace(held, tab, at) {
  requestAnimationFrame(() => {
    if (held.showing !== tab.id) return;
    const editor = held.editor;
    editor.dispatch({
      // Clamped, because the file on disk may have got shorter since.
      effects: window.CM6.EditorView.scrollIntoView(Math.min(at, editor.state.doc.length), {
        y: "start",
      }),
    });
  });
}

function paintEditor(view, tab) {
  if (!window.CM6) {
    void ensureVendorCm6().then(() => {
      if (stillShowing(tab)) paintEditor(view, tab);
    }, () => {});
    return;
  }
  const host = view.querySelector(".file-edit");
  if (tab.draft === undefined) tab.draft = tab.text;
  let held = editorViews.get(tab.pane);
  if (!held) {
    held = { editor: new window.CM6.EditorView({ state: editorStateFor(tab), parent: host }), showing: tab.id };
    editorViews.set(tab.pane, held);
    tab.cmText = tab.draft;
    // Scrolling on its own moves neither the document nor the selection, so
    // the update listener never hears about it. A scroll event does not
    // bubble either, which is why this is on the scroller itself rather than
    // among the editor's own DOM handlers.
    held.editor.scrollDOM.addEventListener("scroll", () => {
      const owner = tabs.find((one) => one.id === held.showing);
      if (owner) rememberEditorPlace(held.editor, owner);
      refreshEditorMinimapViewport(held);
    });
  } else if (held.showing !== tab.id) {
    // The outgoing document is parked on ITS tab, so coming back is a
    // hand-over rather than a re-read: undo stack, folds and selection
    // included. Orca keeps its Monaco model the same way (`keepCurrentModel:
    // true`); the textarea this replaces kept none of it.
    const leaving = tabs.find((other) => other.id === held.showing);
    if (leaving) leaving.cmState = held.editor.state;
    const parked = tab.cmState;
    held.editor.setState(parked ?? editorStateFor(tab));
    held.showing = tab.id;
    // A fresh state was built FROM the draft; a parked one describes whatever
    // the draft was when it was parked, and `cmText` already says which.
    if (!parked) tab.cmText = tab.draft;
  }
  const editor = held.editor;
  // Something other than the editor moved the draft — a re-read from disk, or
  // a restored session's saved typing. Replaced as a transaction rather than
  // a new state so the undo stack and the selection survive it.
  if (tab.cmText !== tab.draft) {
    editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: tab.draft } });
    tab.cmText = tab.draft;
  }
  // The label lives on the host in ui/index.html, because `applyLocale` walks
  // markup and CodeMirror's editable node is built at runtime. Copied across
  // on every repaint, which is also every locale change.
  editor.contentDOM.setAttribute("aria-label", host.getAttribute("aria-label") ?? "");
  syncMarkdownSpellcheck(held);
  // Where the eye was, put back on mount — Orca restores its two caches at
  // the same moment (`MonacoEditor:937`). The caret rode in with the state;
  // the line is asked for separately, and one frame later, for the reason
  // written over `restoreEditorPlace`.
  const seen = scrollCache.get(scrollKeyOf(tab));
  if (seen?.at) restoreEditorPlace(held, tab, seen.at);
  syncEditorMinimap(held);
  paintGitBlameForEditor(editor, tab, view);
  void fetchGitBlame(tab);
}

/* What the header says about this file's edits.
 *
 * Four states, and the order matters: the file being GONE outranks it having
 * been rewritten, which outranks the person's own unsaved mark — each one up
 * changes what saving would do more than the one below it.
 *
 * Written straight in rather than through `say`, and that is correct here —
 * this note carries no translation key, so `applyLocale` never visits it. It
 * follows the language the other way the rule allows: `setLocale` repaints
 * this surface (`repaintDocumentsForLocale` → `updateStage` → `paintDoc`). */
function paintSaveNote(tab) {
  const view = docViewOf(tab);
  const note = view.querySelector(".file-view-note");
  // The diff header has no reload button — its own reload is reopening the
  // diff, which is a different question from re-reading one file.
  const reload = view.querySelector(".file-view-reload") ?? { hidden: true };
  // No reload for a deleted file: there is nothing on disk to read, and the
  // button would be an error message with a delay on it.
  reload.hidden = tab.gone || !tab.stale;
  // A diff whose modified side is not a file on disk — a deletion. Orca's
  // `readOnly: !editable` said out loud, because a two-column editor that
  // silently refuses the keyboard reads as broken rather than as read-only.
  if (tab.kind === "diff" && tab.version == null) {
    note.textContent = t("diff.readOnly", "읽기 전용 — 디스크에 파일이 없습니다");
    note.classList.remove("is-unsaved");
    return;
  }
  // 갤러리에서 연 다른 프로젝트의 문서(t-16006): 저장소가 읽어 준 글이다. 디스크에서 바뀌었는지
  // 묻지도, 저장하지도 않으니 아래의 표식은 하나도 서지 않는다. 표의 상한에서 잘렸으면 그 말도 한다.
  if (tab.readOnly) {
    let said = t("artifacts.readOnlyNote", "읽기 전용 — 열린 프로젝트 밖의 문서입니다.");
    if (tab.cut != null) {
      said += " " + t("artifacts.readOnlyCut", "앞 {{shown}}만 보입니다 (전체 {{total}}) — 전체는 「Finder에서 보기」로.", {
        shown: artifactBytesWord(new TextEncoder().encode(tab.text).length),
        total: artifactBytesWord(tab.cut),
      });
    }
    note.textContent = said;
    note.classList.remove("is-unsaved");
    return;
  }
  if (tab.gone) {
    note.textContent = t("file.deletedOnDisk", "디스크에서 삭제되었습니다 — 이 창의 내용이 마지막 사본입니다. 저장하면 파일을 다시 만듭니다.");
    note.classList.add("is-unsaved");
    return;
  }
  if (tab.stale) {
    note.textContent = t("file.changedOnDisk", "디스크에서 바뀌었습니다. 다시 읽거나, 다시 저장해 덮어씁니다.");
    note.classList.add("is-unsaved");
    return;
  }
  if (isDirty(tab)) {
    note.textContent = t("file.unsaved", "저장 안 됨");
    note.classList.add("is-unsaved");
    return;
  }
  note.textContent = tab.saved ? t("file.saved", "저장했습니다.") : "";
  note.classList.remove("is-unsaved");
}

/* ---- the diff, side by side ----
 *
 * Orca's `DiffViewer` (DiffViewer-MmUuThJc.js:431-446), which is a Monaco
 * DiffEditor with seven options set. Six of them are what CodeMirror's merge
 * view already is or already has — `minimap: {enabled:false}` (the file-only
 * minimap controller never mounts here), `scrollBeyondLastLine: false` (no `scrollPastEnd`
 * extension), `lineNumbers: "on"`, `automaticLayout: true`, `find:
 * monacoFindOptions`. The two that are decisions are honoured here by name:
 * `renderSideBySide` is the person's toggle below, and `originalEditable:
 * false` with `readOnly: !editable` is the pair of rules that decides which
 * of the two documents can be typed in.
 *
 * WORD WRAP IS OFF, and that is the one place the diff deliberately differs
 * from the file editor beside it. Orca's two builders are opposites and both
 * were measured: `buildFileEditorWordWrapOptions` reads `=== false ? "off" :
 * "on"` and `buildDiffEditorWordWrapOptions` reads `=== true ? "on" : "off"`.
 * A wrapped line in a diff moves the line beside it out of step with its
 * partner, which is the one thing two columns exist to keep.
 *
 * WHAT DID NOT MOVE is the diff itself. git still computes it, Rust still
 * parses it, and Rust's ceiling still decides whether anything crosses at all
 * — `file_diff` hands back the two documents ONLY on the road where the
 * ceiling passed and there are changed lines to show. Everything else keeps
 * the rows: the withheld card, the untracked file, the binary file, and the
 * inline shape of this very toggle. Those rows are also where a review note
 * is written, so the annotate-and-send surface is untouched by all of this. */

/* Which shape a diff opens in — Orca's `renderSideBySide`, remembered. Read
 * from the boot report before the first diff can be opened. */
let diffSideBySide = true;

/* Whether this tab has a pair of documents to lay side by side. Asked in one
 * place so the toggle, the painter and the header cannot disagree about what
 * the merge view is able to show. */
function diffMergeable(tab) {
  return Boolean(tab?.texts);
}

/* The merge view's own colours, on top of the editor's.
 *
 * `editorThemeExtension` is passed to both documents unchanged — the font,
 * the gutter, the selection and the caret are the editor's, because a diff
 * that renders text differently from the editor that fixes it is two products.
 * What is added here is the merge view's own vocabulary, and every colour in
 * it is the `--diff-*` pair this window already paints its rows and its
 * source-control tallies with. CodeMirror's own base theme hard-codes
 * `#ee4433`/`#22bb22`; those are out-argued here rather than left to fight
 * the treatment switch. */
let mergeTheme = null;

function mergeThemeExtension() {
  if (mergeTheme) return mergeTheme;
  mergeTheme = window.CM6.EditorView.theme({
    // The two editors sit in one scroll box, so this is the element that has
    // to be the height of the surface rather than the height of the file.
    // Half a pixel under the editor: denser gutters and inline decorations
    // read oversized at full size (Orca computeDiffEditorFontSize,
    // editor-font-zoom.ts:28-32).
    "&": {
      height: "100%",
      fontSize: "var(--diff-font-size, var(--editor-font-size, var(--text-xs)))",
    },
    // Removed on the committed side, added on the working side. The pair is
    // the row render's, so a change is the same colour whichever shape it is
    // being read in.
    "&.cm-merge-a .cm-changedLine, & .cm-deletedChunk": {
      backgroundColor: "var(--diff-del-surface)",
    },
    "&.cm-merge-b .cm-changedLine, & .cm-inlineChangedLine": {
      backgroundColor: "var(--diff-add-surface)",
    },
    // The word-level marks inside a changed line — the thing the row render
    // cannot do at all. An underline rather than a fill: the line already
    // carries the wash, and a second fill on top of it reads as a selection.
    "&.cm-merge-a .cm-changedText, & .cm-deletedChunk .cm-deletedText": {
      background: "linear-gradient(var(--diff-del), var(--diff-del)) bottom/100% 2px no-repeat",
    },
    "&.cm-merge-b .cm-changedText": {
      background: "linear-gradient(var(--diff-add), var(--diff-add)) bottom/100% 2px no-repeat",
    },
    "&.cm-merge-b .cm-deletedText": { backgroundColor: "var(--diff-del-surface)" },
    // A comment on a changed line takes the diff's comment ink: the editor's own grey reads under 4.5:1
    // on those washes (t-83721). The side-by-side view draws no active line.
    "&.cm-merge-a .cm-changedLine, &.cm-merge-b .cm-changedLine, & .cm-deletedChunk, & .cm-inlineChangedLine": {
      "--syntax-comment": "var(--diff-comment-ink)",
    },
    // The 3px rail down the gutter, which is the row render's inset bar in
    // the one place a two-column view has room for it.
    "&.cm-merge-a .cm-changedLineGutter, & .cm-deletedLineGutter": {
      background: "var(--diff-del)",
    },
    "&.cm-merge-b .cm-changedLineGutter": { background: "var(--diff-add)" },
    // The spacer rows the merge view inserts to keep the two sides in step.
    // Quiet on purpose — they are the absence of a line, not a line.
    ".cm-collapsedLines": {
      padding: "var(--space-1) var(--space-3)",
      background: "var(--surface-well)",
      color: "var(--ink-mist)",
      fontFamily: "var(--font-ui)",
      fontSize: "var(--text-2xs)",
    },
  });
  return mergeTheme;
}

/* What each side of the merge view is built with. The editor's own extensions
 * minus the ones that belong to editing a whole file — no autocomplete, no
 * line wrapping, for the reason written above. Search state IS here: ⌘F on
 * this surface is the doc-find bar riding CodeMirror's query (Orca opens
 * monaco's own find widget on the same surface, DiffViewer.tsx:433), and
 * `setSearchQuery` needs `CM.search()` to land in. No searchKeymap, so
 * CodeMirror's stock panel never stands — the chord stays the window's. */
function diffExtensions(tab, editable) {
  const CM = window.CM6;
  return [
    CM.lineNumbers(),
    CM.highlightSpecialChars(),
    CM.drawSelection(),
    CM.search(),
    CM.highlightSelectionMatches(),
    findWash().field,
    CM.EditorState.allowMultipleSelections.of(true),
    CM.EditorState.readOnly.of(!editable),
    CM.EditorView.editable.of(editable),
    CM.keymap.of([...CM.defaultKeymap, ...CM.historyKeymap]),
    editable ? CM.history() : [],
    diffWrapCompartmentOf().of(editingPrefs?.diff_word_wrap ? CM.EditorView.lineWrapping : []),
    editorThemeExtension(),
    mergeThemeExtension(),
    CM.syntaxHighlighting(editorHighlightStyle()),
    // The same table the editor reads, so a diff of a `.rs` file is coloured
    // by the same grammar the tab that edits it uses.
    window.CM6.languageFor(tab.path) ?? [],
    // Only the side that can be typed in reports. A listener on the committed
    // side would be a listener on a document nothing can change.
    editable ? CM.EditorView.updateListener.of(onDiffUpdate) : [],
  ];
}

/* The live merge views, one per split leaf — the rule every per-leaf surface
 * in this window follows, and the rule the editor beside it follows. */
const diffViews = new Map();

function diffEntryOf(view) {
  for (const held of diffViews.values()) if (held.merge.b === view) return held;
  return null;
}

/* Every change to the modified side, from wherever it came.
 *
 * A transaction rather than a DOM `input` event, which is the difference
 * between hearing about typing and hearing about typing, undo, redo, paste
 * and the re-seat below — all of which move the document and all of which the
 * dirty mark is a statement about. */
function onDiffUpdate(update) {
  if (!update.docChanged) return;
  const held = diffEntryOf(update.view);
  const owner = held && tabs.find((tab) => tab.id === held.showing);
  if (!owner) return;
  const typed = update.state.doc.toString();
  // The document was just MADE equal to the draft — a re-seat, a save landing.
  // Nothing was typed, so nothing is marked: recording it would clear the
  // "저장했습니다" note on the save that just wrote it.
  if (typed !== owner.draft) diffTyped(owner, typed);
  held.text = typed;
}

/* A leaf folded away, or a leaf that has stopped showing a diff. Two editors
 * dropped without `destroy()` keep their DOM listeners and their measure
 * loops, and the merge view holds a third of its own. */
function dropDiffView(group) {
  const held = diffViews.get(group);
  if (!held) return;
  held.merge.destroy();
  diffViews.delete(group);
}

/* Everything one keystroke in the modified side has to move.
 *
 * The same three facts the editor's own typed-handler moves, because they are
 * the same three facts: `draft` is what a save writes, `text` is what the disk
 * last held, and the difference between them IS the dirty mark. Nothing here
 * is a diff-shaped copy of the editor's model — the tab is the model, and this
 * surface writes into it exactly as the editor does. */
function diffTyped(tab, typed) {
  const was = isDirty(tab);
  tab.draft = typed;
  tab.saved = false;
  paintSaveNote(tab);
  scheduleAutoSave(tab);
  if (was !== isDirty(tab)) renderTabs();
}

function paintDiffMerge(view, tab) {
  if (!window.CM6) {
    void ensureVendorCm6().then(() => {
      if (stillShowing(tab)) paintDiffView(tab);
    }, () => {});
    return;
  }
  const host = view.querySelector(".diff-merge");
  const CM = window.CM6;
  // A stamp is what `write_text_file` demands back, so a document without one
  // is a document this window cannot save — and Orca's `readOnly: !editable`
  // is that sentence. The committed side is never editable either way, which
  // is `originalEditable: false` and is also just true: it is not a file.
  const editable = Boolean(tab.version);
  let held = diffViews.get(tab.pane);
  // Rebuilt rather than re-seated when the leaf changes hands. The editor
  // parks an `EditorState` per tab because a file survives being looked away
  // from; a diff is two documents and a chunk table computed from them, and
  // handing one of those to a merge view from outside would leave the other
  // two describing the file that left.
  if (held && (held.showing !== tab.id || held.docs !== tab.texts)) {
    dropDiffView(tab.pane);
    held = null;
  }
  if (!held) {
    host.replaceChildren();
    const merge = new CM.MergeView({
      a: { doc: tab.texts.original, extensions: diffExtensions(tab, false) },
      b: { doc: tab.draft ?? tab.texts.modified, extensions: diffExtensions(tab, editable) },
      parent: host,
      // Committed on the left, working on the right — the direction every
      // review tool in this window already reads in, and the direction the
      // `+`/`-` tallies above are counted in.
      orientation: "a-b",
      // No revert arrows. They write the committed text back over the working
      // file, which is a git operation wearing an editor's clothes — this
      // window's source-control panel is where a change is discarded, and it
      // asks first.
      revertControls: false,
      highlightChanges: true,
      gutter: true,
    });
    held = { merge, showing: tab.id, docs: tab.texts, text: merge.b.state.doc.toString() };
    diffViews.set(tab.pane, held);
  } else if (tab.draft !== undefined && held.text !== tab.draft) {
    // Something outside the merge view moved the draft — a save landing from
    // the strip, or a restored tab. Replaced as a transaction rather than a
    // rebuild so the caret and the undo stack survive it.
    held.merge.b.dispatch({
      changes: { from: 0, to: held.merge.b.state.doc.length, insert: tab.draft },
    });
    held.text = tab.draft;
  }
  // The label lives on the section in ui/index.html, because `applyLocale`
  // walks markup and CodeMirror's editable node is built at runtime.
  held.merge.b.contentDOM.setAttribute("aria-label", view.getAttribute("aria-label") ?? "");
}

/* Is this tab still the one its leaf is showing?
 *
 * The file surface is shared per leaf, and every await on the disk path is a
 * window in which the person can switch tabs. A repaint that arrives after
 * that would draw the tab that asked for it over the tab now showing — the
 * body would disagree with the strip, and somebody's editor would go off
 * screen. The model is still brought up to date either way; only the drawing
 * waits for the tab to come back. */
function stillShowing(tab) {
  // A target with no tab identity is not seated on any leaf — the combined
  // view's sections are saved through the one save but painted by themselves,
  // and there is no document surface here to write a note into.
  if (!tab.id) return false;
  const on = activeTabIn(tab.pane);
  // Nothing claims this leaf — a tab whose worktree is not the active one is
  // hidden, and painting it is neither harmful nor visible. The guard is for
  // the one case that IS harmful: a DIFFERENT tab holding the surface now.
  return on === null || on.id === tab.id;
}

/* Take what is on disk, keeping the person's place in it.
 *
 * `text` and `draft` move together — `isDirty` is the comparison between them,
 * so advancing one alone would show a file nobody typed in as edited. The
 * caret and the scroll are put back because a re-read that jumps to the top
 * loses the line the person was reading, which is most of why they had the
 * file open. */
async function rereadFile(tab) {
  // Where the person is in the file, read BEFORE the await — after it, the
  // leaf's editor may be showing somebody else's tab and this would be their
  // caret. `editorShowing` answers null in exactly that case.
  const field = editorShowing(tab);
  const at = field?.state.selection.main.head ?? 0;
  const scrolled = field?.scrollDOM.scrollTop ?? 0;
  // What the buffer held when the disk was asked. If it is not still that when
  // the answer lands, somebody typed in the meantime.
  const asked = tab.draft;
  let held;
  try {
    held = await invoke("read_text_file", { path: tab.path });
  } catch (error) {
    if (stillShowing(tab)) {
      docHost(tab.pane, "file").querySelector(".file-view-note").textContent = String(error);
    }
    return false;
  }
  // Somebody typed into this tab while the disk was answering — the same race
  // as switching tabs, inside one tab. A clean tab is re-read because there is
  // nothing to lose, and that stopped being true the moment they touched the
  // keyboard. So it is marked instead, exactly as a tab that was already dirty
  // would be, and the choice is theirs.
  if (tab.draft !== asked) {
    tab.stale = true;
    renderTabs();
    if (stillShowing(tab)) paintSaveNote(tab);
    return false;
  }
  tab.text = held.text;
  tab.draft = held.text;
  tab.version = held.version;
  tab.stale = false;
  // A read that succeeded is proof the file exists, whatever mark said
  // otherwise.
  tab.gone = false;
  tab.saved = false;
  renderTabs();
  // The leaf moved on while this was in flight. The tab now holds what is on
  // disk, and `updateStage` paints it from that when it comes back.
  if (!stillShowing(tab)) return true;
  paintFileView(tab);
  // Put back where they were, clamped to a file that may have got shorter.
  // `paintFileView` has already replaced the document by now, and it did so as
  // a transaction — so this is a correction to a caret that mostly survived,
  // not a rescue of one that was thrown away.
  const back = editorShowing(tab);
  if (back) {
    back.dispatch({ selection: { anchor: Math.min(at, held.text.length) } });
    back.scrollDOM.scrollTop = scrolled;
  }
  const said = docHost(tab.pane, "file").querySelector(".file-view-note");
  said.textContent = t("file.reloaded", "디스크에서 다시 읽었습니다.");
  void fetchGitBlame(tab);
  return true;
}

/* Has this file moved while the tab sat there?
 *
 * Asked when a tab is brought forward, and only then: one stat for the file
 * being looked at. A timer over every open tab would be a cost this window
 * pays forever to answer a question nobody asked yet.
 *
 * A clean tab is re-read, because there is nothing to lose and the stale text
 * is the lie. A dirty one is marked instead — throwing away typing to show
 * somebody a file they were not looking at is the worse of the two wrongs. */
async function checkFileMoved(tab) {
  if (tab?.kind !== "file" || tab.version === undefined) return;
  let now;
  try {
    now = await invoke("file_version", { path: tab.path });
  } catch {
    // Gone, or unreadable. The tab keeps what it has rather than blanking:
    // the text in the field is the last thing that file said.
    return;
  }
  if (now === tab.version) return;
  if (isDirty(tab)) {
    tab.stale = true;
    renderTabs();
    if (stillShowing(tab)) paintSaveNote(tab);
    return;
  }
  await rereadFile(tab);
}

/* The file under this tab is gone from the disk.
 *
 * The tab is NOT closed: the text in the field is the last copy of that file
 * anywhere, and a window that closes it on a delete event has just finished
 * the deletion. The mark is Orca's `setExternalMutation("deleted")`
 * (index-ftls8Hg_.js:147372), drawn with this surface's own save-note. */
function markFileGone(tab) {
  if (tab.gone) return;
  tab.gone = true;
  renderTabs();
  if (stillShowing(tab)) paintSaveNote(tab);
}

/* Work that is only in this window.
 *
 * Two kinds, one comparison. The modified side of a side-by-side diff IS the
 * working file — the same bytes the file tab would open, read by the same
 * command, saved by the same one — so a diff that has been typed in is dirty
 * in exactly the sense a file is, and the strip's mark, the close guard and
 * ⌘S all follow from this one sentence rather than from a second copy of it. */
function isDirty(tab) {
  return (
    (tab?.kind === "file" || tab?.kind === "diff") &&
    tab.draft !== undefined &&
    tab.draft !== tab.text
  );
}

/* Which leaf surface a document's header note is written on. The file view
 * and the diff view carry the same `.file-view-note`, because the note says
 * the same thing on both. */
function docViewOf(tab) {
  return docHost(tab.pane, tab.kind === "diff" ? "diff" : "file");
}

/* ---- find and replace in file (⌘F) ----
 *
 * Find AND replace now, which the textarea could not honestly offer: a
 * replace-all across a plain field is one `value` re-assignment that throws
 * away the undo stack and puts the caret at the end. Underneath a document
 * model it is a transaction — undoable with ⌘Z, saved with ⌘S, and shown
 * where it happened. Orca's find is Monaco's, with the same three abilities;
 * this reaches them through `@codemirror/search`.
 *
 * Our own row rather than CodeMirror's panel: this one is already in the
 * grid, already translated by `applyLocale`, and already puts the count where
 * the eye is. What is behind every control is `SearchQuery`.
 *
 * It works on the source. A rendered preview has no offsets to select into,
 * so asking to find in one switches to the source first rather than searching
 * something the person cannot see. */

/* How many matches are counted before the count gives up and says "and more".
 *
 * A bound arrived with the size cap: the ceiling went from 512 KiB to 4 MiB,
 * so `e` in a large source file is now hundreds of thousands of positions,
 * and walking every one of them on every keystroke in the find field is work
 * nobody asked for. Stepping still wraps — within the first `FIND_MAX`, which
 * is more matches than a person walks by hand. */
const FIND_MAX = 5000;

/* Where the matches are, in order, up to the bound. The query does the
 * matching, so case sensitivity is one flag rather than two `toLowerCase`
 * calls that a regex or a whole-word option would immediately outgrow. */
function findMatches(editor, query) {
  const at = [];
  const cursor = query.getCursor(editor.state);
  for (let hit = cursor.next(); !hit.done; hit = cursor.next()) {
    at.push({ from: hit.value.from, to: hit.value.to });
    if (at.length >= FIND_MAX) break;
  }
  return at;
}

/* The wash behind every other hit — held by this window, not borrowed.
 *
 * CodeMirror's own search highlighter paints ONLY while its own panel is
 * open (bundle, `highlight({query, panel})`: no panel, no decorations), and
 * this window's find bars are not that panel — so the wash the find bar
 * promised had quietly never been painted. The decorations wear CodeMirror's
 * own class name, so `editorThemeExtension`'s `.cm-searchMatch` pair colours
 * them and no second theme exists. Lazy because `window.CM6` arrives after
 * this file does. */
let findWashHeld = null;
function findWash() {
  if (findWashHeld) return findWashHeld;
  const CM = window.CM6;
  const set = CM.StateEffect.define();
  const mark = CM.Decoration.mark({ class: "cm-searchMatch" });
  const field = CM.StateField.define({
    create: () => CM.Decoration.none,
    update(value, tr) {
      for (const effect of tr.effects) if (effect.is(set)) return effect.value;
      return tr.docChanged ? value.map(tr.changes) : value;
    },
    provide: (self) => CM.EditorView.decorations.from(self),
  });
  findWashHeld = { set, mark, field };
  return findWashHeld;
}

/* The one transaction a search settles with: the query lands where
 * `replaceNext`/`replaceAll` read it, and the wash lands where the theme
 * paints it. An empty `hits` is how the wash is taken back off. */
function washFind(editor, query, hits) {
  const { set, mark } = findWash();
  editor.dispatch({
    effects: [
      window.CM6.setSearchQuery.of(query),
      set.of(window.CM6.Decoration.set(hits.map((at) => mark.range(at.from, at.to)))),
    ],
  });
}

/* The query the bar currently describes. Built fresh each time rather than
 * kept: the fields ARE the state, and a cached copy would be a second answer
 * to "what is being searched for". */
function findQuery(view, tab) {
  return new window.CM6.SearchQuery({
    search: view.querySelector(".file-find-field").value,
    replace: view.querySelector(".file-find-swap").value,
    caseSensitive: tab.findCase === true,
    // Taken as characters, not as an escape sequence: somebody searching a
    // Windows-line-ending file for `\r` means those two characters.
    literal: true,
  });
}

/* The screen ⌘F should search when a terminal is in front.
 *
 * The ACTIVE pane's, not the tab's first — a split tab is several shells and
 * the one being read is the one to search. `null` for anything that is not a
 * terminal, which is what makes `openFind` able to ask one question. */
function termFindView() {
  const tab = currentTab();
  if (tab?.kind === "term") return termViews.get(activePaneOf(tab)) ?? null;
  if (tab?.kind === "lane") return stageView;
  if (!termFloat.hidden) return floatView;
  return null;
}

/* ⌘G / ⇧⌘G — walk whichever finder is open.
 *
 * One door for both surfaces. A terminal's bar has priority when it is the one
 * showing, and a file's step is the existing `runFind`, so neither engine
 * learns about the other. Pressing it with nothing open does nothing rather
 * than opening a bar: the chord means "the next one", and there is no next
 * one until something has been searched for. */
function stepFind(step) {
  const chat = chatFindPage();
  if (chat?.find && !chat.find.bar.hidden) {
    runChatFind(chat, step);
    return;
  }
  const screen = termFindView();
  if (screen !== null && screen.findOpen()) {
    screen.stepFind(step);
    return;
  }
  const tab = currentTab();
  if (tab?.kind !== "file") return;
  const view = docHost(tab.pane, "file");
  if (view.querySelector(".file-find").hidden) return;
  runFind(tab, step);
}

function openFind() {
  // A conversation in front is what ⌘F searches — the page a pane was turned
  // to stands over its terminal, and the terminal's history is not what the
  // person is reading (draft C8, t-82196).
  const chat = chatFindPage();
  if (chat) {
    openChatFind(chat);
    return;
  }
  const tab = currentTab();
  // ⌘F in a terminal used to be silence — `openFind` returned on anything that
  // was not a file, so the key everybody presses did nothing and the terminal
  // read as broken rather than as lacking a feature. A 5000-line scrollback
  // with one error in it is exactly the case a person needs this for, and the
  // wheel was the only way to it.
  const screen = termFindView();
  if (screen !== null && (tab?.kind === "term" || tab?.kind === "lane")) {
    screen.openFind();
    return;
  }
  // 프리뷰에서 찾기도 같은 손짓이다(1-g38): ⌘F는 앞에 선 판이 답한다 —
  // 터미널이면 그 화면이, 파일이면 그 편집기가, 프리뷰면 그려진 글이.
  if (tab && DOC_FIND_ROOTS[tab.kind]) {
    // side-by-side diff도 같은 바다 — 다만 그 아래에서는 DOM Range 대신
    // CodeMirror 검색이 걷는다(mergeEditorShowing이 다섯 손 안에서 가른다).
    openDocSearch(tab, docHost(tab.pane, tab.kind));
    return;
  }
  if (tab?.kind !== "file") return;
  if (tab.mode !== "text" && !tab.raw) {
    tab.raw = true;
    paintFileView(tab);
  }
  const view = docHost(tab.pane, "file");
  const field = view.querySelector(".file-find-field");
  const editor = editorShowing(tab);
  view.querySelector(".file-find").hidden = false;
  paintFindCase(view, tab);
  // Whatever is selected is usually what somebody pressing ⌘F is looking
  // for. A selection spanning lines is not a search term, so it is left.
  const picked = editor
    ? editor.state.sliceDoc(editor.state.selection.main.from, editor.state.selection.main.to)
    : "";
  if (picked !== "" && !picked.includes("\n")) field.value = picked;
  field.focus();
  field.select();
  runFind(tab, 0);
}

function closeFind(tab) {
  const view = docHost(tab.pane, "file");
  view.querySelector(".file-find").hidden = true;
  const editor = editorShowing(tab);
  // The wash comes off with the bar; the selected match stays, because that
  // is where the person was looking when they closed it.
  if (editor) washFind(editor, findQuery(view, tab), []);
  // The keyboard goes back to the text with the match still selected.
  editor?.focus();
}

/* The case toggle wears its own state, because a button that changes what a
 * search means and looks identical either way is a button that lies. */
function paintFindCase(view, tab) {
  view.querySelector(".file-find-case").setAttribute("aria-pressed", String(tab.findCase === true));
}

/* `step` of 0 means "from where the caret is", which is what opening the bar
 * and typing into it does; ±1 walks the list and wraps. */
function runFind(tab, step) {
  const view = docHost(tab.pane, "file");
  const count = view.querySelector(".file-find-count");
  const editor = editorShowing(tab);
  const query = findQuery(view, tab);
  if (!editor || !query.valid) {
    count.textContent = "";
    // An emptied field takes its wash with it — matches for a query that no
    // longer exists are a painted lie.
    if (editor) washFind(editor, query, []);
    return;
  }
  // Set even when nothing matches: the query is what `replaceNext` and
  // `replaceAll` read, and the wash is every other hit behind the current.
  const hits = findMatches(editor, query);
  washFind(editor, query, hits);
  if (hits.length === 0) {
    count.textContent = t("file.findNone", "일치 없음");
    return;
  }
  let index;
  if (step === 0) {
    const from = editor.state.selection.main.from;
    index = hits.findIndex((at) => at.from >= from);
    if (index < 0) index = 0;
  } else {
    index = ((tab.findAt ?? 0) + step + hits.length) % hits.length;
  }
  tab.findAt = index;
  const at = hits[index];
  // One transaction carries both: the match is selected, and the editor is
  // asked to bring it into view. The textarea needed the line worked out and
  // the scroll set by hand because a field does not scroll to a selection it
  // was handed while unfocused — a document model has no such gap.
  editor.dispatch({ selection: { anchor: at.from, head: at.to }, scrollIntoView: true });
  count.textContent = t("file.findHits", "{{at}}/{{count}}", {
    at: index + 1,
    // At the bound the number becomes "5000+" rather than a lie. No key of
    // its own: what changes is the value, not the sentence around it.
    count: hits.length >= FIND_MAX ? `${FIND_MAX}+` : hits.length,
  });
}

/* Replace, one match or all of them.
 *
 * `all` is deliberately a separate road rather than a loop over the other:
 * CodeMirror's `replaceAll` is ONE transaction, so ⌘Z takes back the whole
 * sweep. A loop would leave a hundred undo steps and the person would still
 * be pressing ⌘Z when they gave up. */
function runReplace(tab, all) {
  const view = docHost(tab.pane, "file");
  const editor = editorShowing(tab);
  const query = findQuery(view, tab);
  if (!editor || !query.valid) return;
  editor.dispatch({ effects: window.CM6.setSearchQuery.of(query) });
  if (all) window.CM6.replaceAll(editor);
  else window.CM6.replaceNext(editor);
  // The document moved under the search, so the count is recomputed from what
  // is there now. Step 0 rather than ±1: after a replace the person is at the
  // match that follows, not the one they named.
  runFind(tab, 0);
}

/* The bar's controls, wired once per leaf. The second leaf's surface is a
 * clone and a clone carries no listeners, so this runs for both. */
function wireFind(view) {
  if (view.dataset.findWired) return;
  view.dataset.findWired = "yes";
  const field = view.querySelector(".file-find-field");
  const stepBy = (step) => {
    const tab = currentTab();
    if (tab?.kind === "file") runFind(tab, step);
  };
  const swapBy = (all) => {
    const tab = currentTab();
    if (tab?.kind === "file") runReplace(tab, all);
  };
  field.addEventListener("input", () => stepBy(0));
  field.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      const tab = currentTab();
      if (tab?.kind === "file") closeFind(tab);
      return;
    }
    if (event.key !== "Enter") return;
    event.preventDefault();
    stepBy(event.shiftKey ? -1 : 1);
  });
  // Enter in the replace field replaces, which is where a hand that has just
  // typed the replacement already is.
  view.querySelector(".file-find-swap").addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      const tab = currentTab();
      if (tab?.kind === "file") closeFind(tab);
      return;
    }
    if (event.key !== "Enter") return;
    event.preventDefault();
    swapBy(event.shiftKey);
  });
  view.querySelector(".file-find-case").addEventListener("click", () => {
    const tab = currentTab();
    if (tab?.kind !== "file") return;
    tab.findCase = tab.findCase !== true;
    paintFindCase(view, tab);
    // From the caret again rather than from the current index: a search that
    // just changed meaning has a different list, and index 4 of the old one
    // points nowhere in the new.
    runFind(tab, 0);
  });
  for (const button of view.querySelectorAll(".file-find-step")) {
    button.addEventListener("click", () => stepBy(Number(button.dataset.step)));
  }
  view.querySelector(".file-find-swap-one").addEventListener("click", () => swapBy(false));
  view.querySelector(".file-find-swap-all").addEventListener("click", () => swapBy(true));
  view.querySelector(".file-find-close").addEventListener("click", () => {
    const tab = currentTab();
    if (tab?.kind === "file") closeFind(tab);
  });
}

/* What the backend calls a save it refused because the file moved. Matched,
 * not shown: the sentence a person reads is in the catalogs. */
const STALE_SAVE = "zerocode:stale-save";

/* ⌘S. Writes what is in the field and makes that the file's text — the same
 * value the dirty check is against, so saving is what clears the mark.
 *
 * THE ONLY WRITE. The modified side of a side-by-side diff is the working
 * file, so ⌘S there arrives here — not at a second save path with its own
 * idea of optimistic locking, its own `create_if_missing` and its own set of
 * bugs to find twice. What that costs is one word in the guard below; what a
 * second one would cost is a file saved two ways.
 *
 * A diff with no version is Orca's `readOnly: !editable` reaching this far:
 * there is nothing to hand back to the backend's version check, so there was
 * never an editor to type in and there is nothing here to write. */
async function saveFile(tab) {
  if (tab?.kind !== "file" && tab?.kind !== "diff") return false;
  if (tab.artifact?.snapshot) return false;
  // 읽기 전용 탭(t-16006): 저장소가 읽어 준 글이지 이 프로젝트의 파일이 아니다 — 쓸 곳이 없다.
  if (tab.readOnly) return false;
  if (tab.draft === undefined) return false;
  // Read-only, and only a diff can be. A file tab always came back from
  // `read_text_file` with a stamp; a diff's is absent exactly when there is no
  // working file behind the modified side — a deletion, which this window
  // shows and does not offer to write.
  if (tab.kind === "diff" && tab.version == null) return false;
  cancelAutoSave(tab);
  while (tab.saveInFlight) await tab.saveInFlight;
  let finishSave = () => {};
  const inFlight = new Promise((done) => (finishSave = done));
  tab.saveInFlight = inFlight;
  // The write owns the exact draft present when this save began. Typing can
  // continue while native I/O is in flight; those newer bytes must stay dirty
  // rather than being reported as the bytes this response wrote.
  const draft = tab.draft;
  try {
    // Already told that the file moved, and asked to save anyway: that is the
    // person overwriting on purpose, so this save carries what is on disk NOW
    // rather than what the tab last read. The refusal has to be a dead end for
    // exactly one keystroke, not forever.
    //
    // Not for a file that is GONE: there is nothing to ask for a version of,
    // and asking would fail the save on the one road where the tab's text is
    // the last copy of the file. A tab can wear both marks — rewritten, then
    // deleted — so the gone one has to win here as it does in the note.
    if (tab.stale && !tab.gone) {
      try {
        tab.version = await invoke("file_version", { path: tab.path });
      } catch (error) {
        if (stillShowing(tab)) {
          docViewOf(tab).querySelector(".file-view-note").textContent = String(error);
        }
        return false;
      }
    }
    let written;
    try {
      // The last argument is this window reporting the deletion it was told
      // about, not a licence to create: the backend makes a file again only
      // for a tab that carries the mark, and refuses a save into an empty path
      // otherwise. So it is the tab's own mark, never a written-in `true`.
      written = await invoke("write_text_file", {
        path: tab.path,
        text: draft,
        version: tab.version,
        createIfMissing: tab.gone === true,
      });
    } catch (error) {
      // The one failure with a way forward. The backend names it with a marker
      // rather than a sentence, so the words here are this window's and follow
      // the language.
      if (String(error).includes(STALE_SAVE)) {
        tab.stale = true;
        // This particular refusal is proof that something is standing at that
        // path now — whichever road it came from — so a tab that was carrying
        // the deleted mark stops carrying it. The note it falls back to is the
        // one with a way forward: reload, or save again to overwrite.
        tab.gone = false;
        renderTabs();
        if (stillShowing(tab)) paintSaveNote(tab);
        return false;
      }
      if (stillShowing(tab)) {
        const note = docViewOf(tab).querySelector(".file-view-note");
        note.textContent = String(error);
        note.classList.add("is-unsaved");
      }
      return false;
    }
    tab.text = draft;
    // What the file is now, from the write itself. Statting for it again would
    // race the next writer and could hand back a stamp for somebody else's
    // bytes.
    tab.version = written;
    // The write is proof the file is there — it either survived or was just
    // made again. Leaving the gone mark on would keep a banner up saying the
    // file is missing while the person is looking at the save that put it
    // back.
    tab.stale = false;
    tab.gone = false;
    tab.saved = tab.draft === draft;
    persistStageLayouts({ worktree: tab.worktree });
    // ⌘S on a fresh untitled markdown is the person saying KEEP — even when
    // what they kept is empty — so the untouched-close reclaim must never fire
    // for this path again. The backend forgets its mint for the same reason.
    if (tab.untitledFresh) {
      tab.untitledFresh = false;
      invoke("release_untitled_markdown", { path: tab.path }).catch(() => {});
    }
    renderTabs();
    if (stillShowing(tab)) {
      paintSaveNote(tab);
    }
    if (tab.kind === "file") void fetchGitBlame(tab);
    // 저장된 글자는 다른 판이 보고 있는 그 파일이기도 하다 — 나란히 선 판이
    // 있으면 방금 쓴 것을 다시 읽어 온다(1-g36·1-g39).
    refreshDerivedViewsOf(tab.path);
    // What changed on disk changed what git has to say about it, and both
    // surfaces that answer that question are on screen.
    reloadBadges();
    if (!el("activity-scm").hidden) refreshScm();
    return true;
  } finally {
    if (tab.saveInFlight === inFlight) tab.saveInFlight = null;
    finishSave();
  }
}

/* ---- markdown ----
 *
 * Orca's `MarkdownPreview` spot. Written here rather than vendored: the
 * window has no bundler and no network at runtime, and a preview is a few
 * block rules — the risky half of a markdown library is the HTML passthrough
 * this one does not have.
 *
 * Nothing on this path touches `innerHTML`. Every node is built and every
 * string arrives as `textContent`, so a document that contains a `<script>`
 * shows the person the characters `<script>` — which is what a file viewer
 * is supposed to do with them. */

/* 지금 그리고 있는 문서의 자리(1-g36): 상대 경로를 어디에서 재는지(`base`),
 * 문서 안 앵커가 어느 판을 뒤지는지(`page`).
 *
 * 인자가 아니라 이 자리에 두는 이유는 두 가지다. 그리는 일은 동기적이라 두
 * 문서가 이 자리를 겹쳐 쓸 수 없고, 무엇보다 `paintMarkdown`·`paintInlineTokens`·
 * `mdLink`의 서명은 Rust 문지기가 글자 그대로 붙잡고 있는 것이라 늘릴 수 없다.
 * 나중에 눌릴 손은 만들어질 때 이 자리를 제 것으로 쥔다 — 누를 때는 이미
 * 비어 있다. */
let mdWhere = null;

/* 읽기 전용 문서를 그리는 동안(t-16006) 켜 두는 자리: 그 문서의 상대 링크는 갈 곳이 없다.
 * 문서는 열린 프로젝트 밖에 서 있고, 상대 경로를 프로젝트의 파일 문으로 풀면 다른 파일이
 * 열리거나 「path escapes the project」가 뜬다. `mdWhere`와 같은 이유로 인자가 아니라
 * 이 자리에 둔다. */
let mdInertLinks = false;

/* 제목의 이름표: 소문자, 공백은 -, 글자와 숫자가 아닌 것은 버린다. 한글도
 * 글자이므로 남는다(유니코드 letter). */
function mdSlug(said) {
  return said
    .trim()
    .toLowerCase()
    .replace(/\s+/g, "-")
    .replace(/[^\p{L}\p{N}_-]/gu, "");
}

/* 그리고 그 이름표는 `md-`를 달고 판에 붙는다.
 *
 * 접두사가 붙는 이유는 짧지 않다: 이름표는 문서가 짓는 것이고 이 창에도 제
 * 이름표가 있다. 접두사가 없으면 `# sidebar-menu`라고 쓴 문서 하나가 창이
 * `getElementById`로 찾는 원소를 가로챌 수 있다 — 문서는 제 판 안에서만
 * 이름을 가진다. */
function mdHeadingId(said) {
  return `md-${mdSlug(said)}`;
}

/* 문서가 선 자리에서 잰 상대 경로. `..`는 걸어 올라가고, 절대 경로와 자리를
 * 모르는 경우는 그대로 둔다. */
function resolveDocPath(base, href) {
  if (!base || href.startsWith("/")) return href;
  const parts = `${base}/${href}`.split("/");
  const walked = [];
  for (const part of parts) {
    if (part === "." || (part === "" && walked.length > 0)) continue;
    if (part === "..") {
      if (walked.length > 1) walked.pop();
      continue;
    }
    walked.push(part);
  }
  return walked.join("/");
}

/* 문서 안의 #링크가 찾아가는 곳 — 링크가 쥔 것은 사람이 쓴 조각이므로 이름표로
 * 옮겨서 찾는다. */
function scrollToDocHeading(page, id) {
  scrollToDocHeadingId(page, mdHeadingId(id));
}

/* 그리고 이름표를 이미 쥔 쪽(목차, 1-g37)이 부르는 같은 문. 이름표를 하나씩
 * 견주는 것은 `querySelector`가 아니라서다 — 한글 이름표는 선택자 문법이 아니다. */
function scrollToDocHeadingId(page, id) {
  if (!page) return;
  for (const head of page.querySelectorAll(".md-head")) {
    if (head.id !== id) continue;
    head.scrollIntoView({ block: "start" });
    return;
  }
}

/* 링크는 이 창의 기존 정책을 탄다 — 스킴이 어느 문인지 정한다.
 *
 * 여전히 `<a href>`가 아니다: 웹뷰 안의 앵커는 앱 자신을 다른 곳으로 실어
 * 보내고, 그것은 뷰어가 사람에게 할 수 있는 일이 아니다. 대신 span이 무엇을
 * 하는 손인지 정한다 — http(s)는 브라우저 링크 라우팅을 따라(터미널·편집기
 * 링크와 같은 주인이 설정이 정한 문으로 보낸다), `#`은 이
 * 문서 안의 제목으로, 그 밖의 상대 경로는 문서의 자리에서 재어 편집기로.
 * 알 수 없는 스킴은 문이 아니다 — 주소를 단 글자로만 남는다. */
/* Where a link points inside its file — the extension reads a link's tail
 * the same way (`wg`, 2.1.280): `path:12`, `path:12-20`, `path#L12`,
 * `path#L12-L20` open at their first line; any other fragment is a heading,
 * left off the path as it always was. */
const DOC_HREF_PLACE = /^([^:#]+?)(?:[:#]L?(\d+)(?:-L?\d+)?)?$/;

function docHrefPlace(href) {
  const hit = DOC_HREF_PLACE.exec(href);
  return hit?.[2] !== undefined ? { path: hit[1], line: Number(hit[2]) } : { path: href.split("#")[0] };
}

/* Decode percent-encoded bytes in a local destination (a fragment or file path
 * markdown-it encoded), leaving malformed escapes untouched. */
function decodeLocalDestination(raw) {
  try {
    return decodeURI(raw);
  } catch {
    return raw;
  }
}

function mdLink(label, href, line = undefined, encoded = false) {
  const where = mdWhere;
  const node = document.createElement("span");
  node.className = "md-link";
  node.textContent = label || href;
  node.dataset.tip = href;
  if (canonicalHttpLink(href) !== null) {
    node.classList.add("md-link--external");
    actsAsButton(node, (event) => routeHttpLink(href, event));
    return node;
  }
  if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("//")) {
    node.classList.add("md-link--external");
    return node;
  }
  const local = encoded ? decodeLocalDestination(href) : href;
  node.textContent = label || local;
  node.dataset.tip = local;
  if (local.startsWith("#")) {
    node.classList.add("md-link--anchor");
    actsAsButton(node, () => scrollToDocHeading(where?.page ?? null, local.slice(1)));
    return node;
  }
  if (mdInertLinks) {
    node.classList.add("md-link--external");
    return node;
  }
  const place = docHrefPlace(local);
  const at = line ?? place.line;
  actsAsButton(node, () => openDocLink(where?.base ?? "", place.path, at));
  return node;
}

/* A link's file, opened where it points — and only when nothing can be read
 * there, looked for further (t-83039).
 *
 * A relative link is looked for by its tail among the checkout's files. An
 * answer names a file the way a person does: 「terminal.rs」 for
 * crates/zerocode-shell/src/cmd/terminal.rs. Measured from the checkout's top
 * that is no file, and the press handed the person the disk's own refusal. The
 * look is the file finder's (`search_files`), asked only by a press whose open
 * failed — drawing a link asks the disk nothing. Only a link that lands inside
 * the checkout that look walks is looked for: one measured from another
 * checkout would find a namesake here. An absolute path is where it says it
 * is. Whatever lands outside the checkout and the vault — an absolute path, or
 * a link measured from another checkout — goes to `openOutsideDocLink` when the
 * project's door refuses it. Every other failure is one sentence, never the
 * disk's own refusal, which stays on its hover. */
function openDocLink(base, path, line) {
  const opts = { preview: true, ...(line !== undefined && { line }) };
  const at = resolveDocPath(base, path);
  const refusal = (error) => `${at}: ${error}`;
  const inCheckout = !at.startsWith("/") || artifactPathUnder(at, activeWorktreePath);
  if (!inCheckout && !artifactPathUnder(at, secondBrainVault)) {
    return openPath(at, { ...opts, unread: (error) => void openOutsideDocLink(at, refusal(error)) });
  }
  const tail = path.startsWith("/") ? "" : path.replace(/^(?:\.{1,2}\/)+/, "");
  if (inCheckout && tail !== "") {
    return openPath(at, { ...opts, unread: (error) => void findDocLink(tail, opts, refusal(error)) });
  }
  return openPath(at, { ...opts, unread: (error) => sayLinkUnfound(tail || basename(at), refusal(error)) });
}

/* A file outside the project the person pressed (t-83039): an agent's answer
 * named a note it wrote in its own scratch folder. The project's door refused
 * it, as it must. When the path lies in the folder of a session this window
 * holds — the backend asks its session table, never the path's spelling — it
 * is read for a tab nobody can write, its relative links inert, as a gallery
 * document from another project is (t-16006). Any other path is not opened:
 * one sentence says so, with the refusal on its hover. */
async function openOutsideDocLink(path, refusal) {
  let held;
  try {
    held = await invoke("session_scratch_document", { path });
  } catch (error) {
    sayDocLinkFailure(t("file.scratchUnread", "이 파일은 글로 열 수 없어요: {{name}}", { name: basename(path) }), `${path}: ${error}`);
    return;
  }
  if (!held) {
    sayDocLinkFailure(t("file.outsideProject", "프로젝트 밖 파일이라 여기서 열지 않아요"), refusal);
    return;
  }
  openTab({
    id: `scratch-doc:${path}`,
    kind: "file",
    path,
    text: held.text,
    draft: held.text,
    mode: renderedAs(path),
    readOnly: true,
    preview: true,
  });
  markFirstRun("opened_file");
}

/* A link that did not open, said in one sentence with what the disk said on
 * its hover — once however often the link is pressed. */
function sayDocLinkFailure(words, refusal) {
  if (!standingToast(words, "halt")) toast(words, "halt", { tip: refusal });
}

/* A link whose file is not where it was looked for. */
function sayLinkUnfound(name, refusal) {
  sayDocLinkFailure(t("file.linkUnfound", "이 파일을 체크아웃에서 찾지 못했어요: {{name}}", { name }), refusal);
}

/* The checkout's files whose path ends with the link's: one opens at the line
 * the link named, several stand in the file finder with the name typed in, and
 * none is one sentence with what the disk said on its hover — said once
 * however often the link is pressed. */
async function findDocLink(tail, opts, refusal) {
  const root = activeWorktreePath;
  const name = basename(tail);
  let hits = [];
  // The finder's own cap (`hit_cap`, explorer_policy.json) bounds this look as it bounds the
  // finder: a name more files hold than that can miss the one the link meant.
  try {
    hits = (await invoke("search_files", { query: name })) ?? [];
  } catch {
    // A look that could not run found nothing; the sentence below says so.
  }
  if (root !== activeWorktreePath) return;
  const found = hits.filter((hit) => hit === tail || hit.endsWith(`/${tail}`));
  if (found.length === 1) {
    openPath(found[0], opts);
    return;
  }
  if (found.length > 1) {
    openPalette("file", { query: name, found });
    return;
  }
  sayLinkUnfound(tail, refusal);
}

/* 그림. 바깥 그림은 이 창이 대신 받아오지 않는다 — 문서가 가리킨 곳으로 창이
 * 몰래 나가는 일은 없다. 대역(alt)만 자리를 지키고, 주소는 손끝에 남는다.
 * 프로젝트 안의 그림은 이미지 뷰어가 쓰는 그 문으로 읽어 와 앉힌다. */
function mdImage(alt, src) {
  const where = mdWhere;
  const outward = /^[a-z][a-z0-9+.-]*:/i.test(src) || src.startsWith("//");
  const target = outward ? src : decodeLocalDestination(src);
  if (outward || !where) {
    const stub = document.createElement("span");
    stub.className = "md-image-stub";
    stub.textContent = alt || target;
    stub.dataset.tip = target;
    return stub;
  }
  const node = document.createElement("img");
  node.className = "md-image";
  node.alt = alt;
  node.draggable = false;
  void inlineDocImage(node, resolveDocPath(where.base, target.split("#")[0]));
  return node;
}

/* 그림 하나를 제자리에 앉힌다 — 읽지 못하면 대역만 남는다. */
async function inlineDocImage(node, path) {
  let image;
  try {
    image = await invoke("read_image_file", { path });
  } catch {
    const stub = document.createElement("span");
    stub.className = "md-image-stub";
    stub.textContent = node.alt || path;
    stub.dataset.tip = path;
    node.replaceWith(stub);
    return;
  }
  node.src = `data:${image.mime};base64,${image.data}`;
}

/* ---- the markdown reader (2026-12-06, window artifact p-a51d4eba58110837) ----
 *
 * The words are read by markdown-it (`vendor/markdown.js` — `window.MDIT.parse`
 * answers its tokens) and drawn here, a node at a time. The scanner this window
 * wrote for itself drew 219 of CommonMark's 652 examples as the specification
 * draws them: an underscore inside a name leaned its middle, a blank line ended
 * a list so the numbers after a code block began again at 1, a cell's escaped
 * bar split the cell, a quote's list was one line, a bracket inside an address
 * cut the link. Reading is the parser's now; what a token becomes is still this
 * window's, with the classes the stylesheet and the passes after it already
 * read (`md-para`, `md-head`, `md-list`, `md-quote`, `md-block`, `md-table`,
 * `md-code`, `md-task`). Two of the reader's rules are not the specification's,
 * on purpose (build-markdown.mjs): a bold run closes before a Korean particle,
 * and a row of dashes under a sentence is a rule, never a heading.
 *
 * Nothing on this path touches the browser's HTML parser. A tag a model wrote
 * arrives as a token and is drawn as the characters it is; the three that
 * carry no behaviour (`MD_INERT_TAGS`) and a line break are built as elements. */
const MD_INERT_TAGS = new Set(["kbd", "sub", "sup"]);

/* A rendered block remembers the source lines it came from. Review notes use
 * that stable source coordinate rather than DOM offsets, which change with
 * fonts, wrapping and Mermaid's asynchronous replacement. */
function markMarkdownReviewTarget(node, startLine, endLine = startLine) {
  node.classList.add("md-review-target");
  node.dataset.markdownStartLine = String(startLine);
  node.dataset.markdownLine = String(Math.max(startLine, endLine));
  return node;
}

/* Whether a block is written with the lines it was born on. A document's page
 * needs them — its review notes and its selection speak in source lines — and an
 * answer in a conversation is read by nothing that asks for a line, so its
 * painter (`paintHelperProse`) turns them off for the length of its own paint:
 * four attributes a block that nobody reads, on every block of every answer.
 * Held here, as `mdWhere` is, because painting is synchronous. */
let mdLineMarks = true;

/* An answer's single-pass state (`paintHelperProse`): collects code fences,
 * tables, file-chip candidates and mermaid presence while nodes are built, and
 * turns bare paths and URLs into doors directly so no second DOM walk or
 * `querySelectorAll` sweep is needed. `null` outside conversation prose. */
let mdProse = null;

/* The words' tokens, as the vendored reader answers them. */
function markdownTokens(text) {
  return window.MDIT.parse(text);
}

/* Top-level block tokens alone (inline rules skipped), for `settledCut`. */
function markdownBlockTokens(text) {
  return window.MDIT.parseBlocks(text);
}

function mdAppendText(into, text) {
  if (mdProse !== null) appendHelperProseText(into, text);
  else into.appendChild(document.createTextNode(text));
}

function paintMarkdown(body, text) {
  paintMarkdownTokens(body, markdownTokens(text));
}

/* A block's element under `parent`: its class, and — when the reader knows
 * them — the lines it was born on (1-g43) and its review target. */
function mdStand(parent, tag, name, token) {
  const node = document.createElement(tag);
  const map = mdLineMarks ? token.map : null;
  if (map) {
    // The marks `markMarkdownReviewTarget` writes, written once each: this runs for every block of a document.
    const start = String(map[0] + 1);
    node.className = name ? name + " md-review-target" : "md-review-target";
    node.setAttribute("data-line", start);
    node.setAttribute("data-markdown-start-line", start);
    node.setAttribute("data-markdown-line", String(Math.max(map[0] + 1, map[1])));
  } else if (name) {
    node.className = name;
  }
  parent.appendChild(node);
  return node;
}

/* The tokens from `from` to `to`, as nodes under `body`. The range is a run of
 * whole top-level blocks: a streaming answer draws the blocks that closed and
 * the block still being written from one reading each (`paintLiveAnswerNow`). */
function paintMarkdownTokens(body, tokens, from = 0, to = tokens.length) {
  const open = [body];
  let here = body;
  for (let at = from; at < to; at += 1) {
    const token = tokens[at];
    switch (token.type) {
      case "inline":
        paintInlineTokens(here, mdTaskMarked(here, token.children));
        break;
      case "paragraph_open":
        // A tight item's words are the item's own: no paragraph stands between them.
        if (!token.hidden) here = mdStand(here, "p", "md-para", token);
        open.push(here);
        break;
      case "heading_open":
        here = mdStand(here, token.tag, "md-head", token);
        open.push(here);
        break;
      case "heading_close":
        // 제목마다 이름표 — 문서 안의 `#`링크가 이걸 보고 찾아온다(1-g36).
        here.id = mdHeadingId(here.textContent);
        open.pop();
        here = open[open.length - 1];
        break;
      case "bullet_list_open":
        here = mdStand(here, "ul", "md-list", token);
        open.push(here);
        break;
      case "ordered_list_open": {
        here = mdStand(here, "ol", "md-list", token);
        const start = token.attrGet("start");
        if (start !== null) here.start = Number(start);
        open.push(here);
        break;
      }
      case "list_item_open":
        here = mdStand(here, "li", "", token);
        open.push(here);
        break;
      case "blockquote_open":
        here = mdStand(here, "blockquote", "md-quote", token);
        open.push(here);
        break;
      case "table_open": {
        const table = mdStand(here, "table", "md-table", token);
        if (mdProse !== null) mdProse.tables.push(table);
        here = table;
        open.push(here);
        break;
      }
      case "tr_open":
        here = here.appendChild(document.createElement("tr"));
        open.push(here);
        break;
      case "th_open":
      case "td_open": {
        here = here.appendChild(document.createElement(token.tag));
        // 구분 줄의 콜론이 열의 정렬을 말한다(GFM) — 말하지 않은 열은 그대로 둔다.
        const style = token.attrGet("style");
        if (style !== null) {
          const align = /text-align:\s*(left|center|right)/.exec(style);
          if (align) here.style.textAlign = align[1];
        }
        open.push(here);
        break;
      }
      // Rows stand under the table itself, as the stylesheet reads them.
      case "thead_open":
      case "thead_close":
      case "tbody_open":
      case "tbody_close":
        break;
      case "fence":
      case "code_block": {
        const block = mdStand(here, "pre", "md-block", token);
        // The fence's whole first line: the code bar reads its language and the
        // file it names from it (`fenceInfoOf` — 「rust title="src/a.rs"」).
        const said = token.type === "fence" ? token.info.trim() : "";
        if (said) block.dataset.language = said;
        const code = token.content;
        block.textContent = code.endsWith("\n") ? code.slice(0, -1) : code;
        if (mdProse !== null) {
          mdProse.fences.push(block);
          if (said === "mermaid") mdProse.mermaid = true;
        }
        break;
      }
      case "hr":
        mdStand(here, "hr", "", token);
        break;
      case "html_block": {
        // A model's markup is words, not a document: it stands as the text it is.
        const para = mdStand(here, "p", "md-para", token);
        const raw = token.content.trimEnd();
        if (mdProse !== null) appendHelperProseText(para, raw);
        else para.textContent = raw;
        break;
      }
      default:
        if (token.nesting === -1) {
          open.pop();
          here = open[open.length - 1];
        }
    }
  }
}

/* GFM 할 일 상자: 문서가 그린 대로 보이되 눌리지는 않는다 — 여기는 읽는
 * 자리고, 고치는 자리는 원본이다. An item's first words carry it. */
function mdTaskMarked(host, tokens) {
  const first = tokens[0];
  if (first === undefined || first.type !== "text" || first.content.charCodeAt(0) !== 91 || host.firstChild !== null) return tokens;
  const item = host.localName === "li" ? host
    : host.localName === "p" && host.parentElement?.localName === "li" && host === host.parentElement.firstElementChild ? host.parentElement : null;
  const task = item ? /^\[([ xX])\]\s+/.exec(first.content) : null;
  if (!task) return tokens;
  const box = document.createElement("input");
  box.type = "checkbox";
  box.className = "md-task";
  box.checked = task[1] !== " ";
  box.disabled = true;
  host.appendChild(box);
  return [{ type: "text", content: first.content.slice(task[0].length) }, ...tokens.slice(1)];
}

/* One run of inline tokens, as nodes under `into`. */
function paintInlineTokens(into, tokens) {
  const open = [into];
  let here = into;
  for (let at = 0; at < tokens.length; at += 1) {
    const token = tokens[at];
    switch (token.type) {
      case "text":
        mdAppendText(here, token.content);
        break;
      case "code_inline": {
        const node = document.createElement("code");
        node.className = "md-code";
        node.textContent = token.content;
        here.appendChild(node);
        if (mdProse !== null && mdProse.chips !== null && helperChipPath(token.content)) mdProse.chips.push(node);
        break;
      }
      case "softbreak":
        here.appendChild(document.createTextNode(" "));
        break;
      case "hardbreak":
        here.appendChild(document.createElement("br"));
        break;
      case "strong_open":
      case "em_open":
      case "s_open":
        here = here.appendChild(document.createElement(token.tag));
        open.push(here);
        break;
      case "strong_close":
      case "em_close":
      case "s_close":
        open.pop();
        here = open[open.length - 1];
        break;
      case "link_open": {
        // The window's link is a door (`mdLink`); inline emphasis or code inside
        // its label keeps its marks without ever opening a link inside a link.
        let label = "";
        let formatted = false;
        let end = at + 1;
        for (let depth = 1; end < tokens.length; end += 1) {
          const inner = tokens[end];
          if (inner.type === "link_open") depth += 1;
          else if (inner.type === "link_close" && (depth -= 1) === 0) break;
          else if (inner.type === "softbreak") label += " ";
          else if (inner.type === "text") label += inner.content;
          else if (inner.type === "code_inline") {
            label += inner.content;
            formatted = true;
          } else if (inner.type === "strong_open" || inner.type === "em_open" || inner.type === "s_open" || inner.type === "hardbreak") {
            formatted = true;
          }
        }
        const link = mdLink(label, token.attrGet("href") ?? "", undefined, true);
        if (formatted && label !== "") {
          const outerProse = mdProse;
          mdProse = null;
          try {
            link.textContent = "";
            paintInlineTokens(link, tokens.slice(at + 1, end));
          } finally {
            mdProse = outerProse;
          }
        }
        here.appendChild(link);
        at = end;
        break;
      }
      case "image":
        // 그림과 링크는 한 규칙이다 — 앞의 `!` 하나가 둘을 가른다(1-g36).
        here.appendChild(mdImage(token.content, token.attrGet("src") ?? ""));
        break;
      case "html_inline": {
        const tag = /^<(\/?)([a-z][a-z0-9]*)\s*\/?>$/i.exec(token.content);
        const name = tag ? tag[2].toLowerCase() : "";
        if (name === "br") {
          here.appendChild(document.createElement("br"));
        } else if (MD_INERT_TAGS.has(name) && tag[1] === "") {
          here = here.appendChild(document.createElement(name));
          open.push(here);
        } else if (MD_INERT_TAGS.has(name) && here.localName === name && open.length > 1) {
          open.pop();
          here = open[open.length - 1];
        } else {
          mdAppendText(here, token.content);
        }
        break;
      }
      default:
        if (token.content) mdAppendText(here, token.content);
    }
  }
}

/* ---- mermaid ----
 *
 * Orca's `MermaidViewer` / `MermaidBlock` spot
 * (MermaidViewer-dUZcjW_i.js, MermaidBlock-O_45bwHQ.js, 1.4.164).
 *
 * The diagram is laid out in Rust — `render_mermaid` answers with placed marks,
 * never markup — and this half turns each mark into an element. Which is why
 * there is no sanitising step here: Orca runs DOMPurify over the SVG string its
 * bundled engine produces, and there is no string on this path to purify. Every
 * label arrives through `textContent`.
 *
 * Orca reaches for the engine twice over: once for a `.mmd` file's rich view,
 * once for a ```mermaid fence inside a markdown file. Both go through
 * `paintDiagram` here. */
const SVG_NS = "http://www.w3.org/2000/svg";

/* Marks are drawn in the order Rust listed them, and each is one element.
 *
 * The `default` is a return rather than a throw: a mark kind added to the Rust
 * side before this one learns it should cost that one shape, not the diagram. */
function markNode(mark) {
  if (mark.mark === "rect") {
    const node = document.createElementNS(SVG_NS, "rect");
    node.setAttribute("x", mark.x);
    node.setAttribute("y", mark.y);
    node.setAttribute("width", mark.width);
    node.setAttribute("height", mark.height);
    if (mark.radius > 0) node.setAttribute("rx", mark.radius);
    node.setAttribute("class", mark.class);
    return node;
  }
  if (mark.mark === "polygon" || mark.mark === "polyline") {
    const node = document.createElementNS(SVG_NS, mark.mark);
    node.setAttribute("points", mark.points.map((point) => point.join(",")).join(" "));
    node.setAttribute("class", mark.class);
    return node;
  }
  if (mark.mark === "text") {
    const node = document.createElementNS(SVG_NS, "text");
    node.setAttribute("x", mark.x);
    node.setAttribute("y", mark.y);
    node.setAttribute("text-anchor", mark.anchor === "start" ? "start" : "middle");
    node.setAttribute("class", mark.class);
    // The one way a label enters the document.
    node.textContent = mark.text;
    return node;
  }
  return null;
}

/* One drawing as an `<svg>`.
 *
 * `viewBox` with no width or height, plus the CSS rule that gives it
 * `max-width: 100%`, is Orca's own sizing contract for these
 * (`.mermaid-block svg { max-width: 100%; height: auto }`) — the diagram
 * shrinks to the column and never forces a horizontal scroll of the page.
 * `--mmd-width` hands the stylesheet the drawing's own width as a number: in
 * markdown it stops shrinking where its smallest text reaches the caption
 * size, and scrolls inside its block past that. */
function diagramNode(drawing) {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", `0 0 ${drawing.width} ${drawing.height}`);
  svg.setAttribute("width", drawing.width);
  svg.setAttribute("height", drawing.height);
  svg.setAttribute("role", "img");
  svg.setAttribute("class", "mmd");
  svg.style.setProperty("--mmd-width", drawing.width);
  for (const mark of drawing.marks) {
    const node = markNode(mark);
    if (node) svg.appendChild(node);
  }
  return svg;
}

/* What to say when there is no picture.
 *
 * Orca shows `Diagram error:` and the source, because its engine either draws or
 * throws. Here the two reasons are different and get different words: a kind
 * with no layout yet, and a file past the node bound. Both keep the source
 * underneath, which is the part that is still useful. */
function diagramNote(undrawn) {
  if (!undrawn) return null;
  if (undrawn.why === "too_large") {
    return t("mermaid.tooLarge", "노드가 너무 많아 그리지 않습니다 ({{nodes}}개 이상, 한도 {{limit}})", {
      nodes: undrawn.nodes,
      limit: undrawn.limit,
    });
  }
  return t("mermaid.undrawn", "{{kind}} 다이어그램은 아직 그리지 않습니다", {
    kind: undrawn.why === "kind" ? undrawn.name : "",
  });
}

/* How the window asks Rust for layouts (t-58437).
 *
 * - `inFlight`: the layouts asked at once. The rest wait in line, in the order
 *   their fences were first looked at — the ones on screen first
 *   (`lookAtMermaidFences`) — so a page of two dozen diagrams lands them a few
 *   at a time rather than in one burst.
 * - `keptMarks`: the layouts remembered by their source, least recently drawn
 *   let go first; counted in marks, which is what a layout holds. A fence
 *   painted again with the same source is drawn as it is painted — a check's
 *   pane rebuilt by its poll, a conversation's row back from the shelf, the
 *   answer's turn standing where its stream was, a card opened again — with
 *   no request and no frame in which it stands as code. The source is the
 *   whole key: `render_mermaid` is given nothing else, and a drawing's colours
 *   are tokens, so the dark and light treatments share one layout. A layout
 *   that came to depend on the theme would need the theme in the key. */
const MERMAID_LAYOUT = Object.freeze({ inFlight: 2, keptMarks: 8192 });

const mermaidLayout = {
  // What each source's layout came to, least recently drawn first.
  kept: new Map(),
  keptMarks: 0,
  // What a source asked and not answered yet will answer, in line or in
  // flight: one request a source, however many fences wait for it.
  asked: new Map(),
  // The requests waiting for a slot, and the slots taken.
  line: [],
  flying: 0,
};

/* The layout `source` came to, or null — and drawn again, it is the most
 * recently drawn. */
function keptMermaidLayout(source) {
  const kept = mermaidLayout.kept.get(source);
  if (kept === undefined) return null;
  mermaidLayout.kept.delete(source);
  mermaidLayout.kept.set(source, kept);
  return kept.render;
}

/* A layout is kept with its marks counted — one more for the answer itself,
 * so a run of undrawn answers is bounded too. */
function keepMermaidLayout(source, render) {
  const held = mermaidLayout.kept.get(source);
  if (held !== undefined) {
    mermaidLayout.kept.delete(source);
    mermaidLayout.keptMarks -= held.marks;
  }
  const marks = 1 + (render.drawing?.marks?.length ?? 0);
  mermaidLayout.kept.set(source, { render, marks });
  mermaidLayout.keptMarks += marks;
  for (const [oldest, kept] of mermaidLayout.kept) {
    if (mermaidLayout.keptMarks <= MERMAID_LAYOUT.keptMarks) break;
    mermaidLayout.kept.delete(oldest);
    mermaidLayout.keptMarks -= kept.marks;
  }
}

/* The layout of `source`, asked of Rust once however many fences wait for it,
 * and when a slot is free. It answers the render, or null when there is none to
 * draw.
 *
 * A failed call leaves the source showing. `render_mermaid` reads no files and
 * touches no state, so the only way it fails is the window going away, and
 * blanking the text in that moment would be the worst possible answer. The
 * window log gets one line for it, without the source: that is the author's
 * text, and the log is not where it belongs. One line a call, not a fence: the
 * fences that waited on it keep their code together. */
function mermaidLayoutOf(source, ask) {
  const asked = mermaidLayout.asked.get(source);
  if (asked !== undefined) return asked;
  const answer = new Promise((start) => {
    mermaidLayout.line.push(start);
    askNextMermaidLayouts();
  })
    .then(ask)
    .then(
      (render) => {
        // An answer that is not a render leaves the source showing, the same as a
        // failed call. The two are the same situation from here: something went
        // wrong on the way to a layout, and the text is what the person can still use.
        if (!render) {
          tellWindowLog("mermaid: the layout came back empty");
          return null;
        }
        keepMermaidLayout(source, render);
        return render;
      },
      (error) => {
        tellWindowLog(`mermaid: the layout was refused (${error})`);
        return null;
      },
    )
    .finally(() => {
      mermaidLayout.asked.delete(source);
      mermaidLayout.flying -= 1;
      askNextMermaidLayouts();
    });
  mermaidLayout.asked.set(source, answer);
  return answer;
}

/* The requests in line, started while a slot is free. */
function askNextMermaidLayouts() {
  while (mermaidLayout.flying < MERMAID_LAYOUT.inFlight && mermaidLayout.line.length > 0) {
    mermaidLayout.flying += 1;
    mermaidLayout.line.shift()();
  }
}

/* Lay out `source` and put the result in `into`, replacing whatever was there.
 *
 * `into` is passed rather than returned because the call is asynchronous and the
 * element it fills is already on screen — a diagram in a long markdown file
 * should appear where it belongs while the rest of the document is readable,
 * not hold the whole preview back.
 *
 * A layout already made is drawn before this returns: nothing is awaited on that
 * road, so `into` may still stand in a body that is not in the document yet. A
 * refused or empty layout leaves the source showing, and `mermaidLayoutOf` has
 * said so in the window log. */
async function paintDiagram(into, source) {
  let render = keptMermaidLayout(source);
  if (render === null) {
    render = await mermaidLayoutOf(source, () => invoke("render_mermaid", { source }));
    if (render === null) return;
    // The element may have been thrown away while we were waiting — another file
    // opened, or the mode toggled back to source.
    if (!into.isConnected) return;
  }
  const note = diagramNote(render.undrawn);
  into.replaceChildren();
  into.classList.toggle("mmd-block--undrawn", note !== null);
  if (note !== null) {
    const why = document.createElement("p");
    why.className = "mmd-why";
    why.textContent = note;
    into.appendChild(why);
    const shown = document.createElement("pre");
    shown.className = "mmd-source";
    shown.textContent = source;
    into.appendChild(shown);
    return;
  }
  if (render.drawing) into.appendChild(diagramNode(render.drawing));
}

/* The `.mmd` file's rich view: Orca's `.mermaid-viewer` > `.mermaid-viewer-canvas`
 * > `.mermaid-block`, which is the nesting that centres one diagram in a
 * scrolling pane. */
function paintMermaid(body, source) {
  const canvas = document.createElement("div");
  canvas.className = "mmd-canvas";
  const block = document.createElement("div");
  block.className = "mmd-block";
  canvas.appendChild(block);
  body.appendChild(canvas);
  paintDiagram(block, source);
}

/* Turn every ```mermaid fence in a painted markdown body into a diagram.
 *
 * A sweep after the fact rather than a branch inside the markdown walker: the
 * walker is synchronous and this is not, and a fence that stays a code block
 * until its diagram arrives is the correct intermediate state — it is what the
 * author typed. So the fence waits inside the block its diagram will fill, and
 * stays there when the layout fails. The block takes the fence's source lines,
 * so a review note on them stands beside the diagram, not inside the code the
 * diagram replaces.
 *
 * The text paints first: the window's one watcher (`lookAtMermaidFences`)
 * answers after the frame that shows it, and the fences on screen are laid out
 * before the rest. A fence whose layout was made before is drawn with the
 * words, for there is no layout to wait for (`MERMAID_LAYOUT.keptMarks`).
 *
 * A drawing wider than its block scrolls in it, and the block wears
 * `mmd-block--wider` while it does, so the stylesheet can fade the edges the
 * drawing is cut at. A ResizeObserver measures it after layout rather than
 * forcing one: whenever the column changes width, and once the drawing lands.
 * The block is observed afresh then, because a block whose size the drawing
 * left as it was reports nothing; Chromium and WebKit ignore `observe` on a
 * block already observed, hence `unobserve` first.
 *
 * The frame a drawing lands in also says how much its block's height changed:
 * the block sends `mmd-landed`, whose `grew` is the change in px, before that
 * frame is painted. A page that keeps its reader's place by hand — the
 * conversation, which turns the browser's own anchoring off — moves by it. The
 * height it stood at is the one this observer read last, so telling measures
 * nothing more.
 *
 * A fence swept already waits inside its block (`.mmd-block > pre`) and is not
 * swept again, so a body that stands in parts is swept after each part and only
 * its new fences turn — the Artifacts reader stands a long report a few blocks a
 * frame, and a fence is watched once it is in the document (t-134792). */
function paintMarkdownDiagrams(body) {
  const sources = new Map();
  for (const fence of body.querySelectorAll('pre.md-block[data-language="mermaid"]:not(.mmd-block > pre)')) {
    const block = document.createElement("div");
    block.className = "mmd-block mmd-block--inline";
    // A fence drawn without its lines (an answer's) hands none on.
    if (fence.dataset.markdownStartLine !== undefined) markMarkdownReviewTarget(block, Number(fence.dataset.markdownStartLine), Number(fence.dataset.markdownLine));
    fence.classList.remove("md-review-target");
    fence.replaceWith(block);
    block.appendChild(fence);
    sources.set(block, fence.textContent);
  }
  if (sources.size === 0) return;
  const heights = new Map();
  const landing = new Set();
  const resized = new ResizeObserver((entries) => {
    for (const entry of entries) {
      const block = entry.target;
      block.classList.toggle("mmd-block--wider", block.scrollWidth > block.clientWidth);
      const box = entry.borderBoxSize?.[0];
      const height = box ? box.blockSize : entry.contentRect.height;
      const stood = heights.get(block);
      heights.set(block, height);
      if (landing.delete(block) && stood !== undefined && height !== stood) {
        block.dispatchEvent(Object.assign(new Event("mmd-landed", { bubbles: true }), { grew: height - stood }));
      }
    }
  });
  mermaidWatch ??= new IntersectionObserver(lookAtMermaidFences);
  for (const [block, source] of sources) {
    resized.observe(block);
    if (mermaidLayout.kept.has(source)) {
      void paintDiagram(block, source);
      continue;
    }
    mermaidWaiting.set(block, () => {
      void paintDiagram(block, source).then(() => {
        if (!block.isConnected) return;
        landing.add(block);
        resized.unobserve(block);
        resized.observe(block);
      });
    });
    mermaidWatch.observe(block);
  }
}

/* The fences of every markdown body waiting for their first look, and the one
 * watcher that looks — one for the window rather than one a body, so a fence
 * on screen is asked first whichever body it stands in: a conversation paints a
 * body a row. It answers after the frame that shows the words, with every fence
 * painted since: the ones on screen first, the rest in the order they were
 * painted. Each is looked at once and let go, so a body thrown away takes its
 * fences with it. */
const mermaidWaiting = new WeakMap();
let mermaidWatch = null;

function lookAtMermaidFences(entries) {
  const shown = [];
  const rest = [];
  for (const entry of entries) {
    mermaidWatch.unobserve(entry.target);
    (entry.isIntersecting ? shown : rest).push(entry.target);
  }
  for (const block of [...shown, ...rest]) {
    const ask = mermaidWaiting.get(block);
    mermaidWaiting.delete(block);
    if (ask && block.isConnected) ask();
  }
}

/* Every markdown view's painter: the words, then their ```mermaid fences as
 * diagrams — Orca's `MermaidBlock` inside its rich markdown rather than a
 * viewer of its own. A view that paints with `paintMarkdown` alone shows its
 * diagrams as code. */
function paintMarkdownView(body, text) {
  paintMarkdown(body, text);
  paintMarkdownDiagrams(body);
}

/* ---- 렌더된 미리보기 탭 (1-g36) ----
 *
 * Orca의 `MarkdownPreview` 자리. 파일 뷰어에도 markdown 모드가 있지만 그것은 한
 * 탭이 원본과 그림 사이를 오가는 토글이고, 이것은 나란히 서는 판이다 — 왼쪽에서
 * 고치고 오른쪽에서 읽는, Orca가 미리보기로 하는 그 일.
 *
 * 그리는 손은 새로 만들지 않았다. 이 창에는 이미 제 손으로 DOM을 조립하는
 * markdown 워커가 있고(`paintMarkdown`), 두 번째 워커는 두 번째 버그다.
 * 미리보기가 보태는 것은 문서의 자리(`mdWhere` — 상대 경로와 앵커)와 판 위의
 * 장식(언어 딱지와 복사 단추)뿐이다. raw HTML은 여기서도 텍스트로 남는다 —
 * 그게 이 창의 sanitize다. */
function buildMdView() {
  const root = document.createElement("div");
  root.className = "mdview-view";
  root.hidden = true;
  const bar = document.createElement("div");
  bar.className = "mdview-toolbar";
  const name = document.createElement("span");
  name.className = "mdview-name";
  const gap = document.createElement("span");
  gap.className = "mdview-gap";
  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "mdview-toc-toggle";
  toggle.textContent = t("mdview.toc", "목차");
  const refresh = document.createElement("button");
  refresh.type = "button";
  refresh.className = "mdview-refresh";
  refresh.textContent = t("mdview.refresh", "새로고침");
  const raw = document.createElement("button");
  raw.type = "button";
  raw.className = "mdview-raw";
  raw.textContent = t("mdview.raw", "원본 열기");
  // 메모가 몇인지 말하고, 누르면 첫 메모의 블록으로 데려가는 단추(1-g46) —
  // 메모가 없으면 서지 않는다. 복사와 전송도 툴바의 손이다: 카드가 여백에
  // 흩어져 살므로, 전부를 다루는 손은 한 자리에 모은다.
  const notes = document.createElement("button");
  notes.type = "button";
  notes.className = "mdview-notes-toggle";
  notes.hidden = true;
  const noteSend = document.createElement("button");
  noteSend.type = "button";
  noteSend.className = "mdview-notes-send";
  noteSend.textContent = t("mdview.notesSend", "agent 에 보내기");
  noteSend.hidden = true;
  const noteCopy = document.createElement("button");
  noteCopy.type = "button";
  noteCopy.className = "mdview-notes-copy";
  noteCopy.textContent = t("mdview.notesCopy", "agent 용 메모 복사");
  noteCopy.hidden = true;
  bar.append(name, gap, notes, noteSend, noteCopy, toggle, refresh, raw);
  // 프리뷰에서 시작한 찾기 스트립(1-g38) — 이제 문서 뷰 공용이다(P0-15).
  const findbar = buildDocFindBar(() => root._mdviewTab);
  // 판은 둘로 나뉜다: 왼쪽에 목차, 오른쪽에 글. 목차의 오른쪽 모서리가 손잡이다.
  const deck = document.createElement("div");
  deck.className = "mdview-deck";
  const toc = document.createElement("aside");
  toc.className = "mdview-toc";
  const tocHead = document.createElement("div");
  tocHead.className = "mdview-toc-head";
  const tocName = document.createElement("span");
  tocName.className = "mdview-toc-label";
  tocName.textContent = t("mdview.toc", "목차");
  const levels = document.createElement("span");
  levels.className = "mdview-toc-levels";
  for (let level = 1; level <= MD_TOC_EXPAND_ALL; level += 1) {
    const step = document.createElement("button");
    step.type = "button";
    step.className = "mdview-toc-level";
    step.dataset.level = String(level);
    step.textContent = String(level);
    const said =
      level === MD_TOC_EXPAND_ALL
        ? t("mdview.tocExpandAll", "전부 펼치기")
        : t("mdview.tocLevel", "{{level}}수준까지 접기", { level: String(level) });
    step.dataset.tip = said;
    step.setAttribute("aria-label", said);
    levels.appendChild(step);
  }
  const tocGap = document.createElement("span");
  tocGap.className = "mdview-gap";
  const shut = document.createElement("button");
  shut.type = "button";
  shut.className = "mdview-toc-close";
  shut.textContent = "×";
  shut.dataset.tip = t("mdview.tocClose", "목차 닫기");
  shut.setAttribute("aria-label", t("mdview.tocClose", "목차 닫기"));
  tocHead.append(tocName, levels, tocGap, shut);
  const list = document.createElement("div");
  list.className = "mdview-toc-list";
  const grip = document.createElement("div");
  grip.className = "mdview-toc-grip";
  grip.setAttribute("role", "separator");
  grip.setAttribute("aria-orientation", "vertical");
  toc.append(tocHead, list, grip);
  const body = document.createElement("div");
  body.className = "mdview-body";
  const page = document.createElement("article");
  page.className = "mdview-page";
  body.appendChild(page);
  deck.append(toc, body);
  root.append(bar, findbar, deck);
  return root;
}

/* 그룹≠0의 판은 템플릿의 clone이라 리스너가 없다 — 에뮬레이터 뷰의
 * `wireEmulatorHost` 관용구 그대로, 첫 paint가 배선한다(중복 없음). */
function wireMdViewHost(host) {
  if (host._mdviewWired) return;
  host._mdviewWired = true;
  host.querySelector(".mdview-refresh").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (tab) void loadMarkdownPreview(tab);
  });
  host.querySelector(".mdview-raw").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (tab) void openFile(tab.path);
  });
  // 목차의 문 두 짝 — 툴바의 것과 패널 제 안의 것은 같은 일을 한다.
  host.querySelector(".mdview-toc-toggle").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (!tab) return;
    tab.toc = tab.toc === false;
    paintMdView(tab);
  });
  host.querySelector(".mdview-toc-close").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (!tab) return;
    tab.toc = false;
    paintMdView(tab);
  });
  // 수준 단추 다섯은 한 손으로 받는다 — 줄마다 리스너를 다는 것은 줄마다
  // 리스너를 지우는 일이 된다.
  host.querySelector(".mdview-toc-levels").addEventListener("click", (event) => {
    const tab = host._mdviewTab;
    const step = event.target.closest(".mdview-toc-level");
    if (!tab || !step) return;
    collapseMdTocTo(tab, Number(step.dataset.level));
    paintMdToc(tab, host);
  });
  // 프리뷰의 글도 읽는 판이다(1-g41) — 다만 여기서 우클릭은 두 줄을 연다:
  // 복사와, 긁은 글자를 AI에게 남길 메모로 만드는 줄(1-g43).
  const page = host.querySelector(".mdview-page");
  armSelectionCopyMenu(page, (text) => {
    const tab = host._mdviewTab;
    if (!tab) return [];
    const where = mdSelectionLines(page);
    return [
      {
        label: t("mdview.note", "AI 메모 추가"),
        run: () => openMdReviewNoteEditor(tab, text, where),
      },
    ];
  });
  host.querySelector(".mdview-notes-toggle").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (!tab) return;
    // 첫 메모의 블록으로 — Orca의 리뷰 툴바 단추가 하는 그 일.
    const first = sortMdReviewNotes(mdReviewNotesOf(tab))[0];
    if (first) mdJumpToNote(tab, host, first);
  });
  host.querySelector(".mdview-notes-copy").addEventListener("click", () => {
    const tab = host._mdviewTab;
    if (tab) copyMdReviewNotes(tab, host);
  });
  host.querySelector(".mdview-notes-send").addEventListener("click", (event) => {
    const tab = host._mdviewTab;
    if (tab) void sendMdReviewNotes(tab, host, event.currentTarget);
  });
  // 여백의 손들(1-g46)은 판에 위임으로 맨다 — 블록은 문서마다 다시 태어나므로
  // 블록마다 손을 매면 조립마다 다시 매야 한다.
  host.querySelector(".mdview-page").addEventListener("click", (event) => {
    const tab = host._mdviewTab;
    if (!tab) return;
    const add = event.target.closest?.(".mdview-note-add");
    if (add) {
      const seat = add.closest(".mdview-note-block");
      // 같은 블록의 +를 다시 누르면 접는다 — Orca의 activeAnnotationBlockKey 토글.
      if (host._mdComposeAt === seat) {
        closeMdReviewNoteEditor(host);
        return;
      }
      openMdReviewNoteEditor(tab, "", {
        start_line: Number(seat.dataset.noteFrom),
        line_number: Number(seat.dataset.noteTill),
      });
      return;
    }
    // 메모가 있는 블록의 본문을 누르면 그 카드가 눈길을 받는다 — 여백(카드
    // 자신)을 누른 것은 제외: 지우는 손이 곧 부르는 손이 되면 안 된다.
    if (event.target.closest?.(".mdview-note-rail")) return;
    const seat = event.target.closest?.(".mdview-note-block.has-notes");
    if (!seat) return;
    const from = Number(seat.dataset.noteFrom);
    const till = Number(seat.dataset.noteTill);
    const held = sortMdReviewNotes(mdReviewNotesOf(tab)).filter(
      (note) => from <= note.line_number && note.line_number <= till,
    );
    const next = held.find((note) => note !== host._mdActiveNote) ?? held[0];
    if (!next) return;
    host._mdActiveNote = next;
    mdPulseNote(tab, host, next);
  });
  wireMdTocGrip(host);
}

/* 목차의 오른쪽 모서리를 끄는 손 — 변경 트리의 손잡이와 같은 관용구다
 * (`wireChangesTreeResize`): 시작점과 시작 너비를 쥐고, 움직인 만큼 더한다. */
function wireMdTocGrip(host) {
  const grip = host.querySelector(".mdview-toc-grip");
  grip.onpointerdown = (event) => {
    const tab = host._mdviewTab;
    if (!tab || event.button !== 0) return;
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = tab.tocWidth ?? MD_TOC_DEFAULT_WIDTH;
    grip.dataset.dragging = "true";
    grip.setPointerCapture?.(event.pointerId);
    grip.onpointermove = (move) => {
      applyMdTocWidth(tab, host, startWidth + move.clientX - startX);
    };
    const finish = () => {
      delete grip.dataset.dragging;
      grip.onpointermove = null;
      grip.onpointerup = null;
      grip.onpointercancel = null;
    };
    grip.onpointerup = finish;
    grip.onpointercancel = finish;
  };
}

/* 목차가 설 수 있는 너비: 200px보다 좁지 않고, 판의 절반보다 넓지 않다 — 읽을
 * 자리가 목차보다 좁아지는 일은 없다. */
function applyMdTocWidth(tab, host, asked) {
  const deck = host.querySelector(".mdview-deck");
  const room = Math.max(MD_TOC_MIN_WIDTH, deck.clientWidth / 2);
  tab.tocWidth = Math.min(room, Math.max(MD_TOC_MIN_WIDTH, Math.round(asked)));
  host.querySelector(".mdview-toc").style.width = `${tab.tocWidth}px`;
}

function paintMdView(tab) {
  const host = docHost(tab.pane, "mdview");
  wireMdViewHost(host);
  host._mdviewTab = tab;
  host.querySelector(".mdview-name").textContent = basename(tab.path);
  const page = host.querySelector(".mdview-page");
  // 같은 글자를 두 번 그리지 않는다 — 탭을 오갈 때마다 다시 조립하면 읽던
  // 자리(스크롤)를 잃는다. 선택기 목록이 쓰는 그 `_painted` 관용구.
  if (page._painted !== tab.text) {
    page._painted = tab.text;
    renderMarkdownPage(page, tab.text ?? "", dirname(tab.path));
    // 글이 다시 서면 목차도 다시 읽는다 — 판이 곧 목차의 원본이다.
    readMdToc(tab, page);
  }
  // 목차 자체는 매 paint마다 — 접힘도 너비도 보임도 탭이 쥐고 있다.
  paintMdToc(tab, host);
  // 찾기 스트립도 같은 이치로 — 서고 눕는 것은 탭의 상태다(1-g38).
  host.querySelector(".doc-findbar").hidden = tab.docFind !== true;
  paintDocFindCount(tab, host);
  // 메모 줄도 매 paint마다 — 카드도 셈도 탭이 쥐고 있다(1-g43).
  paintMdReviewNotes(tab, host);
}

/* 그려진 판에서 읽어 낸 제목의 나무: 제목 하나는 저보다 작은 수준의 가장 가까운
 * 앞 제목 밑에 선다(스택). 판이 원본이므로 markdown을 두 번 읽지 않는다. */
function mdTocTree(page) {
  const roots = [];
  const stack = [];
  for (const head of page.querySelectorAll(".md-head")) {
    const item = {
      id: head.id,
      level: Number(head.tagName.slice(1)),
      text: head.textContent,
      children: [],
    };
    while (stack.length > 0 && stack[stack.length - 1].level >= item.level) stack.pop();
    (stack.length > 0 ? stack[stack.length - 1].children : roots).push(item);
    stack.push(item);
  }
  return roots;
}

/* 나무를 다시 세우고, 접힘을 그 나무에 견준다 — 사라진 부모의 접힘은 같이
 * 사라진다. 자식 없는 줄은 접힐 수 없으므로 부모만 남는다. */
function readMdToc(tab, page) {
  tab.tocItems = mdTocTree(page);
  const held = tab.tocCollapsed;
  if (!held) return;
  const parents = new Set();
  const walk = (items) => {
    for (const item of items) {
      if (item.children.length > 0) parents.add(item.id);
      walk(item.children);
    }
  };
  walk(tab.tocItems);
  for (const id of [...held]) {
    if (!parents.has(id)) held.delete(id);
  }
}

/* 수준 단추: N을 누르면 N수준 이상의 부모가 전부 접힌다. 5는 접을 수준이 아니라
 * 전부 펼치라는 말이다(Orca의 TOC_EXPAND_ALL_LEVEL). */
function collapseMdTocTo(tab, level) {
  const held = new Set();
  if (level < MD_TOC_EXPAND_ALL) {
    const walk = (items) => {
      for (const item of items) {
        if (item.children.length > 0 && item.level >= level) held.add(item.id);
        walk(item.children);
      }
    };
    walk(tab.tocItems ?? []);
  }
  tab.tocCollapsed = held;
}

/* 목차 판을 그린다. 접힌 줄의 자식은 걷지 않는다 — 숨기는 것이 아니라 애초에
 * 세우지 않는다. */
function paintMdToc(tab, host) {
  // 목차는 기본으로 서 있다 — Orca의 미리보기가 그렇다.
  const panel = host.querySelector(".mdview-toc");
  panel.hidden = tab.toc === false;
  panel.style.width = `${tab.tocWidth ?? MD_TOC_DEFAULT_WIDTH}px`;
  const list = host.querySelector(".mdview-toc-list");
  list.replaceChildren();
  const items = tab.tocItems ?? [];
  if (items.length === 0) {
    const empty = document.createElement("div");
    empty.className = "mdview-toc-empty";
    empty.textContent = t("mdview.tocEmpty", "제목이 없습니다");
    list.appendChild(empty);
    return;
  }
  const page = host.querySelector(".mdview-page");
  const collapsed = tab.tocCollapsed;
  const walk = (held, depth) => {
    for (const item of held) {
      const parent = item.children.length > 0;
      const folded = parent && collapsed?.has(item.id) === true;
      const row = document.createElement("div");
      row.className = "mdview-toc-row";
      // 삼각형은 그 줄의 들여쓰기 안에 산다. 자식이 없는 줄만 그 자리를 비워
      // 두고 한 칸 더 들어간다 — 이름들이 한 선에서 시작한다.
      row.style.paddingLeft = `${
        parent
          ? depth === 0
            ? MD_TOC_INDENT_BASE
            : depth * MD_TOC_INDENT_STEP
          : MD_TOC_INDENT_BASE + depth * MD_TOC_INDENT_STEP
      }px`;
      if (parent) {
        const twist = document.createElement("button");
        twist.type = "button";
        twist.className = "mdview-toc-disclosure";
        // 창이 가진 글리프 하나를 돌려 쓴다 — 트리의 `.twist`와 같은 손짓.
        twist.innerHTML = icon("chevron", !folded);
        const said = folded ? t("mdview.tocOpen", "펼치기") : t("mdview.tocFold", "접기");
        twist.setAttribute("aria-label", said);
        twist.addEventListener("click", (event) => {
          // 삼각형은 줄의 이동이 아니다 — 여기서 멈춘다.
          event.stopPropagation();
          const marks = tab.tocCollapsed ?? new Set();
          tab.tocCollapsed = marks;
          if (marks.has(item.id)) marks.delete(item.id);
          else marks.add(item.id);
          paintMdToc(tab, host);
        });
        row.appendChild(twist);
      }
      const said = document.createElement("span");
      said.className = "mdview-toc-name";
      said.textContent = item.text;
      row.appendChild(said);
      actsAsButton(row, () => scrollToDocHeadingId(page, item.id));
      list.appendChild(row);
      if (!folded) walk(item.children, depth + 1);
    }
  };
  walk(items, 0);
}

/* 한 문서를 판 위에 조립한다: 자리를 세우고, 워커가 그리고, 다이어그램이
 * 들어서고, 마지막으로 코드 울타리가 옷을 입는다. */
function renderMarkdownPage(page, text, base) {
  page.replaceChildren();
  mdWhere = { base, page };
  try {
    paintMarkdownView(page, text);
  } finally {
    // 그리는 동안만 서 있는 자리 — 손들은 이미 제 몫을 쥐었다.
    mdWhere = null;
  }
  dressMarkdownFences(page);
  // 마지막에 여백이 선다(1-g46) — 다이어그램과 울타리가 제 옷을 다 입은 뒤라,
  // 무엇으로 변했든 블록 하나가 여백 한 칸을 얻는다.
  railMdBlocks(page, text);
}

/* 울타리 머리가 그 코드를 부르는 말 — 울타리가 적은 언어, 없으면 창의 「코드」.
 * 문서 뷰어의 울타리와 대화의 울타리(t-22100)가 이 한 규칙을 읽는다. */
function fenceLanguageWords(fence) {
  return fence.dataset.language || t("mdview.code", "코드");
}

/* 코드 울타리에 언어 딱지와 복사 단추를 달아 준다.
 *
 * 워커 안의 가지가 아니라 뒤따르는 비질인 이유는 다이어그램 비질과 같다:
 * 울타리는 파일 뷰어에서도 그려지고, 그 판에는 이 장식이 없다. 그리고 이
 * 비질은 다이어그램 비질 뒤에 온다 — 그림을 기다리는 울타리도 그림이 올
 * 때까지는 코드로 서 있으니 다른 울타리처럼 옷을 입는다. */
function dressMarkdownFences(page) {
  for (const fence of page.querySelectorAll("pre.md-block")) {
    const source = fence.textContent;
    const figure = document.createElement("figure");
    figure.className = "mdview-fence";
    const head = document.createElement("figcaption");
    head.className = "mdview-fence-head";
    const language = document.createElement("span");
    language.className = "mdview-fence-language";
    language.textContent = fenceLanguageWords(fence);
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "mdview-copy";
    copy.textContent = t("mdview.copy", "복사");
    copy.addEventListener("click", () => void clipboardText.write(source));
    head.append(language, copy);
    fence.replaceWith(figure);
    // 울타리 안의 글자는 `code`가 안고 있는다 — 워커가 준 `pre`는 그대로 두고
    // 그 안에서만 한 겹 감싼다.
    const held = document.createElement("code");
    held.textContent = source;
    fence.replaceChildren(held);
    figure.append(head, fence);
  }
}

/* ---- 프리뷰에서 찾기 (1-g38) ----
 *
 * Orca의 미리보기 검색은 글자를 <mark>로 감싸지 않는다 — 감싸는 순간 문서의
 * 구조가 검색 때문에 달라지고, 그 위에서 목차도 앵커도 어긋난다. 대신 CSS
 * Custom Highlight API에 Range를 등록한다: DOM은 그대로 두고 칠하기만 바꾼다.
 *
 * 문이 없는 엔진(옛 WebKit)에서도 세는 일과 옮기는 일은 그대로 한다 — 칠하지
 * 못할 뿐 찾지 못하는 것은 아니다(Orca도 `if (api)`로 감싼다). */
const docSearchRanges = new Map();

/* 등록부와 하이라이트를 만드는 손, 또는 없으면 null.
 *
 * 두 이름 모두 `window.` 너머로 잡는다: 이 창이 부르는 이름은 창이 스스로
 * 정의한 것이어야 한다는 문지기가 있고, 플랫폼의 새 전역은 그 명단(main.rs)에
 * 오르기 전까지 맨이름으로 부를 수 없다. 기능 탐지도 어차피 이 모양이다. */
function mdviewHighlightApi() {
  const registry = window.CSS?.highlights;
  const paint = window.Highlight;
  if (!registry || !paint) return null;
  return { registry, make: (ranges) => new paint(...ranges) };
}

/* 판 안의 글자 마디를 훑어 일치하는 Range를 모은다. 공백뿐인 마디는 지나친다 —
 * 조립된 DOM에는 줄바꿈만 든 텍스트 노드가 태그마다 있다. */
function docMatchRanges(page, query) {
  const needle = query.toLowerCase();
  const ranges = [];
  const walk = document.createTreeWalker(page, NodeFilter.SHOW_TEXT, {
    acceptNode: (node) =>
      node.textContent.trim() === "" ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
  });
  for (let node = walk.nextNode(); node !== null; node = walk.nextNode()) {
    const said = node.textContent.toLowerCase();
    for (let at = said.indexOf(needle); at !== -1; at = said.indexOf(needle, at + needle.length)) {
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + needle.length);
      ranges.push(range);
    }
  }
  return ranges;
}

/* 질의 하나를 판에 건다. 질의가 바뀌면 걸음은 처음으로 돌아간다 — 새 목록의
 * 네 번째는 옛 목록의 네 번째가 아니다. */
/* ---- 문서 찾기 (P0-15) ----
 *
 * 프리뷰의 찾기(1-g38)가 문서 뷰 공용이 된 것: Orca는 어느 문서 뷰에서든
 * ⌘F에 답한다(diff는 편집기 내장 find, `DiffViewer.tsx:434`). 그려진 DOM
 * 위의 한 검색이 전부를 감당하고, 뷰마다 다른 것은 글이 사는 루트뿐이다.
 * side-by-side diff만 예외다 — CodeMirror의 가상 스크롤은 화면 밖 글을
 * DOM에 두지 않으므로, 그 방은 편집기 검색의 길(다음 조각)로 간다. */
const DOC_FIND_ROOTS = {
  mdview: ".mdview-page",
  tokens: ".tokens-body",
  diff: ".diff-rows",
  changes: ".changes-body",
  csv: ".csv-body",
  ipynb: ".ipynb-page",
};

/* side-by-side로 그려진 diff의 수정측 편집기 — 이 판이 그 탭을 보이고 있을
 * 때만. DOM 길(docMatchRanges)은 CodeMirror 가상 스크롤 아래의 글을 볼 수
 * 없으므로, 이 편집기가 서 있으면 doc-find의 손들이 CM 검색으로 갈아탄다.
 * Orca는 같은 표면을 monaco 자체 find 위젯으로 연다(DiffViewer.tsx:433 —
 * find 전용, replace 없음: monaco-find-options.ts). */
function mergeEditorShowing(tab) {
  if (tab?.kind !== "diff" || !diffSideBySide || !diffMergeable(tab)) return null;
  const held = diffViews.get(tab.pane);
  return held && held.showing === tab.id ? held.merge.b : null;
}

/* 질의를 편집기에 앉히고 일치를 센다 — 매번 새로 잰다: 수정측은 타이핑되는
 * 문서라 캐시한 목록은 한 획 뒤의 거짓말이다(file runFind와 같은 이유).
 * 빈 질의도 dispatch한다 — 그것이 CM의 칠을 걷는 손이다. */
function mergeDocHits(tab, editor) {
  const search = boundedQuery(tab.docFindQuery, DOC_SEARCH_QUERY_MAX_BYTES);
  const query = new window.CM6.SearchQuery({ search: search || "", literal: true });
  const hits = search ? findMatches(editor, query) : [];
  washFind(editor, query, hits);
  return hits;
}

/* 찾기 스트립 하나를 짓고 스스로 배선까지 끝낸다 — 다섯 뷰가 같은 바를
 * 나눠 쓰므로 생성과 배선이 갈라지면 어느 뷰 하나가 반쪽 바를 갖게 된다.
 * `resolveTab`은 이 바가 앉은 판의 탭을 답하는 뷰별 결합이고, host는
 * 바의 부모(뷰 루트)다. */
/* index.html이 마크업을 쥔 두 뷰(diff·changes)의 부착 — 템플릿이 처음
 * 지어질 때 한 번, 머리 아래에 바를 앉힌다. 탭 결합은 두 화가가 이미
 * 남기는 `dataset.tab`이다. */
function wireDocFind(view) {
  if (view.querySelector(".doc-findbar")) return;
  const bar = buildDocFindBar(() => tabs.find((one) => one.id === view.dataset.tab));
  // 판마다 머리의 이름이 다르다 — 토큰 화면의 머리는 자기 이름을 쓴다. 바는
  // 머리 바로 밑에 서야 하고, 못 찾으면 판 맨 앞에 선다.
  const head = view.querySelector(".file-view-head, .tokens-head");
  if (head) head.insertAdjacentElement("afterend", bar);
  else view.prepend(bar);
}

function buildDocFindBar(resolveTab) {
  // 결합은 바가 들고 다닌다 — 게이트(the_window_calls_no_function…)는
  // 선언된 이름의 호출만 세므로, 콜백은 `host._mdviewTab`과 같은 멤버
  // 관용으로 부른다.

  const findbar = document.createElement("div");
  findbar.className = "doc-findbar";
  findbar.hidden = true;
  findbar._resolveTab = resolveTab;
  const hostOf = () => findbar.parentElement;
  const findInput = document.createElement("input");
  findInput.className = "doc-find-input";
  findInput.type = "text";
  findInput.spellcheck = false;
  // 지어지는 판은 로드 시점 낱말을 굽는다(보드 메모 6의 함정 1) — 키를
  // 입혀 두면 applyLocale이 고른 언어로 갈아입힌다.
  findInput.dataset.i18nPlaceholder = "doc.find";
  findInput.placeholder = t("doc.find", "문서에서 찾기");
  const findCount = document.createElement("span");
  findCount.className = "doc-find-count";
  const findPrev = document.createElement("button");
  findPrev.type = "button";
  findPrev.className = "doc-find-prev";
  findPrev.innerHTML = icon("back");
  findPrev.dataset.i18nTitle = "doc.findPrev";
  findPrev.dataset.i18nAria = "doc.findPrev";
  findPrev.dataset.tip = t("doc.findPrev", "이전");
  findPrev.setAttribute("aria-label", t("doc.findPrev", "이전"));
  const findNext = document.createElement("button");
  findNext.type = "button";
  findNext.className = "doc-find-next";
  findNext.innerHTML = icon("forward");
  findNext.dataset.i18nTitle = "doc.findNext";
  findNext.dataset.i18nAria = "doc.findNext";
  findNext.dataset.tip = t("doc.findNext", "다음");
  findNext.setAttribute("aria-label", t("doc.findNext", "다음"));
  const findClose = document.createElement("button");
  findClose.type = "button";
  findClose.className = "doc-find-close";
  findClose.textContent = "\u00d7";
  findClose.dataset.i18nTitle = "doc.findClose";
  findClose.dataset.i18nAria = "doc.findClose";
  findClose.dataset.tip = t("doc.findClose", "찾기 닫기");
  findClose.setAttribute("aria-label", t("doc.findClose", "찾기 닫기"));
  const findSepA = document.createElement("span");
  findSepA.className = "doc-find-sep";
  const findSepB = document.createElement("span");
  findSepB.className = "doc-find-sep";
  findbar.append(findInput, findCount, findSepA, findPrev, findNext, findSepB, findClose);
  // 치는 대로 곧장 찾는다 — 로컬 DOM이라 왕복이 없다(브라우저 판의 200ms
  // 디바운스는 판 너머로 질의를 보내는 값, 1-g34).
  findInput.addEventListener("input", () => {
    const tab = findbar._resolveTab();
    if (tab) {
      tab.docFindQuery = findInput.value;
      applyDocSearch(tab, hostOf());
    }
  });
  findInput.addEventListener("keydown", (event) => {
    // 이 줄이 먼저다: 읽는 판에서의 Escape는 탭을 닫는다(창의 Escape 사슬).
    // 상자 안의 키는 상자의 것이다.
    event.stopPropagation();
    const tab = findbar._resolveTab();
    if (!tab) return;
    if (event.key === "Enter") {
      event.preventDefault();
      moveDocMatch(tab, hostOf(), event.shiftKey ? -1 : 1);
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeDocSearch(tab, hostOf());
    }
  });
  findNext.addEventListener("click", () => {
    const tab = findbar._resolveTab();
    if (tab) moveDocMatch(tab, hostOf(), 1);
  });
  findPrev.addEventListener("click", () => {
    const tab = findbar._resolveTab();
    if (tab) moveDocMatch(tab, hostOf(), -1);
  });
  findClose.addEventListener("click", () => {
    const tab = findbar._resolveTab();
    if (tab) closeDocSearch(tab, hostOf());
  });
  return findbar;
}

function applyDocSearch(tab, host) {
  const merge = mergeEditorShowing(tab);
  if (merge) {
    tab.docFindIndex = -1;
    paintDocFindCount(tab, host, mergeDocHits(tab, merge).length);
    return;
  }
  if (tab.kind === "csv") {
    const query = boundedQuery(tab.docFindQuery, DOC_SEARCH_QUERY_MAX_BYTES);
    const sheet = csvSheetOf(tab);
    tab.csvFindHits = query ? csvFindHits(sheet, query) : [];
    tab.csvFindSheet = sheet;
    tab.docFindIndex = -1;
    paintCsvFind(tab, host);
    paintDocFindCount(tab, host, csvFindCount(tab.csvFindHits));
    return;
  }
  const query = boundedQuery(tab.docFindQuery, DOC_SEARCH_QUERY_MAX_BYTES);
  const root = host.querySelector(DOC_FIND_ROOTS[tab.kind] ?? ".mdview-page");
  const ranges = query && root ? docMatchRanges(root, query) : [];
  if (ranges.length > 0) docSearchRanges.set(tab.id, ranges);
  else docSearchRanges.delete(tab.id);
  tab.docFindIndex = -1;
  paintDocSearch();
  paintDocFindCount(tab, host);
}

/* 등록부는 창 전체에 하나뿐이므로, 살아 있는 모든 프리뷰의 Range를 한 이름
 * 아래 모아 건다(Orca의 `paintMatchHighlight`와 같은 모양). 죽은 탭의 Range는
 * 어느 판에도 걸리지 않으니 여기서 걷어낸다. */
function paintDocSearch() {
  const api = mdviewHighlightApi();
  if (!api) return;
  const all = [];
  const active = [];
  for (const [id, ranges] of docSearchRanges) {
    const tab = tabs.find((one) => one.id === id);
    if (!tab) {
      docSearchRanges.delete(id);
      continue;
    }
    all.push(...ranges);
    const at = tab.docFindIndex ?? -1;
    // A sheet's ranges are its drawn cells only, so the match the step stands
    // on is held apart (`paintCsvFind`).
    if (tab.kind === "csv") {
      if (tab.csvFindActive) active.push(tab.csvFindActive);
    } else if (at >= 0 && at < ranges.length) active.push(ranges[at]);
  }
  if (all.length === 0) api.registry.delete(DOC_SEARCH_HIGHLIGHT);
  else api.registry.set(DOC_SEARCH_HIGHLIGHT, api.make(all));
  if (active.length === 0) api.registry.delete(DOC_SEARCH_ACTIVE_HIGHLIGHT);
  else api.registry.set(DOC_SEARCH_ACTIVE_HIGHLIGHT, api.make(active));
}

/* 개수 칸의 규칙: 질의가 없으면 아무 말도 하지 않고, 없으면 없다고 하고,
 * 있으면 몇 번째인지 말한다 — 아직 걷지 않았어도 Enter가 닿을 첫 자리를.
 * 개수의 출처가 다른 길(merge의 CM 일치)은 세 번째 인자로 자기 수를 들고
 * 온다 — 문장은 한 곳에 산다. */
function paintDocFindCount(tab, host, matches = (docSearchRanges.get(tab.id) ?? []).length) {
  const said = host.querySelector(".doc-find-count");
  const query = boundedQuery(tab.docFindQuery, DOC_SEARCH_QUERY_MAX_BYTES);
  if (!query) said.textContent = "";
  else if (matches === 0) said.textContent = t("doc.findNone", "일치 없음");
  else {
    const at = tab.docFindIndex >= 0 ? tab.docFindIndex : 0;
    said.textContent = `${at + 1} / ${matches}`;
  }
}

/* 한 걸음. 처음 누르는 '다음'은 첫 일치로, 처음 누르는 '이전'은 마지막으로 —
 * Orca가 재는 그 식 그대로. */
function moveDocMatch(tab, host, direction) {
  const merge = mergeEditorShowing(tab);
  if (merge) {
    const hits = mergeDocHits(tab, merge);
    if (hits.length === 0) return;
    const cur = tab.docFindIndex ?? -1;
    tab.docFindIndex =
      ((cur >= 0 ? cur : direction === 1 ? -1 : 0) + direction + hits.length) % hits.length;
    const at = hits[tab.docFindIndex];
    // 한 트랜잭션에 선택과 스크롤 — file runFind가 캐럿을 옮기는 그 식.
    merge.dispatch({ selection: { anchor: at.from, head: at.to }, scrollIntoView: true });
    paintDocFindCount(tab, host, hits.length);
    return;
  }
  if (tab.kind === "csv") {
    moveCsvMatch(tab, host, direction);
    return;
  }
  const ranges = docSearchRanges.get(tab.id) ?? [];
  if (ranges.length === 0) return;
  const cur = tab.docFindIndex ?? -1;
  tab.docFindIndex =
    ((cur >= 0 ? cur : direction === 1 ? -1 : 0) + direction + ranges.length) % ranges.length;
  paintDocSearch();
  paintDocFindCount(tab, host);
  // Range는 스스로 스크롤하지 못한다 — 그 시작이 걸린 원소가 대신 간다.
  ranges[tab.docFindIndex].startContainer.parentElement?.scrollIntoView({ block: "nearest" });
}

/* 상자를 연다. 이미 서 있으면 다시 찾지 않고 초점만 옮긴다 — 걷던 자리를
 * 잃지 않기 위해서다. */
function openDocSearch(tab, host) {
  const input = host.querySelector(".doc-find-input");
  if (tab.docFind !== true) {
    // 선택된 글이 보통 찾는 글이다 — Orca의 seedSearchStringFromSelection:
    // 'selection'(monaco-find-options.ts), file openFind와 같은 관용. 줄을
    // 넘는 선택은 검색어가 아니라 두고 간다.
    const merge = mergeEditorShowing(tab);
    if (merge) {
      const picked = merge.state.sliceDoc(
        merge.state.selection.main.from,
        merge.state.selection.main.to,
      );
      if (picked !== "" && !picked.includes("\n")) tab.docFindQuery = picked;
    }
    tab.docFind = true;
    // 바는 직접 세운다 — mdview의 paint도 같은 판정을 그리지만(그쪽 21255
    // 부근), diff·CSV·노트북의 화가는 이 바를 모르고 알 필요도 없다.
    host.querySelector(".doc-findbar").hidden = false;
    input.value = tab.docFindQuery ?? "";
    applyDocSearch(tab, host);
  }
  input.focus();
  input.select();
}

/* 닫으면 칠도 걷힌다 — 질의도 걸음도 놓고, 키는 창으로 돌려준다. merge
 * 길에서는 편집기로 돌려준다: 일치가 선택된 채 읽던 자리가 거기다(file
 * closeFind와 같은 이유). */
function closeDocSearch(tab, host) {
  tab.docFind = false;
  tab.docFindQuery = "";
  tab.docFindIndex = -1;
  docSearchRanges.delete(tab.id);
  // A sheet repaints its cells on every scroll; with no matches held, it paints none.
  tab.csvFindHits = [];
  tab.csvFindActive = null;
  host.querySelector(".doc-find-input").value = "";
  host.querySelector(".doc-findbar").hidden = true;
  paintDocSearch();
  const merge = mergeEditorShowing(tab);
  if (merge) {
    mergeDocHits(tab, merge);
    merge.focus();
    return;
  }
  keySink.focus();
}

/* ---- AI에게 남길 메모 (1-g43) ----
 *
 * Orca 미리보기의 `Add note for the AI`. 이 창에는 이미 그 기능의 절반이 서
 * 있다 — diff의 노트가 같은 Orca 기능의 다른 문이고, 그래서 여기서는 작곡가도
 * (`noteComposer`) 줄 이름표도(`noteLineLabel`) 다시 만들지 않는다. 프리뷰가
 * 보태는 것은 셋뿐이다: 선택이 가리키는 원본의 줄, 그 자리에서 긁어 온 인용,
 * 그리고 그 둘을 agent가 읽는 말로 옮기는 형식.
 *
 * 기억은 창 안에서 끝난다. 무대 기록(`StageTab`)에는 이 칸이 없고 그 규칙은
 * `mdview` 탭 자체를 되살리지 않으므로(stage_layout.rs의 `keeps`), 경로에 매어
 * 둔 이 지도가 창이 사는 동안의 기억이다 — 탭을 닫았다 다시 열어도 그 파일에
 * 붙여 둔 말은 그대로 있다. */
const mdReviewNotesKept = new Map();

/* 카드가 보여 줄 만큼(60자), 그리고 인용이 접히기 시작하는 길이(8줄). */
const MD_NOTE_QUOTE_MAX = 60;
const MD_NOTE_QUOTE_CUT = 57;
const MD_NOTE_EXCERPT_MAX_LINES = 8;
const MD_NOTE_EXCERPT_EDGE_LINES = 4;
const MD_NOTES_COPIED_MS = 1200;
// 부른 카드가 받는 눈길의 길이 — Orca의 attention 타이머 실측 그대로.
const MD_NOTE_PULSE_MS = 900;
// 카드의 복사 단추가 확인의 얼굴로 서 있는 시간 — Orca 실측 그대로.
const MD_NOTE_CARD_COPIED_MS = 1600;

function mdReviewNotesOf(tab) {
  if (!tab.reviewNotes) tab.reviewNotes = mdReviewNotesKept.get(tab.path) ?? [];
  return tab.reviewNotes;
}

function rememberMdReviewNotes(tab) {
  if (tab.reviewNotes?.length > 0) mdReviewNotesKept.set(tab.path, tab.reviewNotes);
  else mdReviewNotesKept.delete(tab.path);
}

/* 선택의 두 끝이 밟고 선 블록의 출생 줄. 도장이 없는 자리는 1로 답한다 — 줄을
 * 모르겠다는 이유로 사람이 쓴 말을 잃는 것보다 낫다. */
function mdSelectionLines(page) {
  const selection = window.getSelection();
  const lineOf = (node) => {
    const held = selectionElement(node)?.closest?.("[data-line]");
    return held && page.contains(held) ? Number(held.dataset.line) : null;
  };
  const ends = [lineOf(selection?.anchorNode), lineOf(selection?.focusNode)].filter((one) =>
    Number.isFinite(one),
  );
  if (ends.length === 0) return { start_line: 1, line_number: 1 };
  return { start_line: Math.min(...ends), line_number: Math.max(...ends) };
}

/* 카드 한 줄에 들어갈 만큼의 인용: 줄바꿈도 들여쓰기도 한 칸으로 눕히고(NBSP와
 * 한자 공백까지 — JS의 `\s`가 이미 그 둘을 안다), 60자에서 끊는다. */
function mdNoteQuote(text) {
  const packed = (text ?? "").replace(/\s+/g, " ").trim();
  if (packed.length <= MD_NOTE_QUOTE_MAX) return packed;
  return `${packed.slice(0, MD_NOTE_QUOTE_CUT).trimEnd()}...`;
}

/* 메모는 쓰인 차례가 아니라 파일과 줄의 차례로 선다 — 읽는 사람도 agent도
 * 문서를 위에서 아래로 읽기 때문이다. */
function sortMdReviewNotes(notes) {
  return [...notes].sort(
    (a, b) =>
      a.file_path.localeCompare(b.file_path) ||
      (a.start_line ?? a.line_number) - (b.start_line ?? b.line_number) ||
      a.line_number - b.line_number ||
      a.created_at - b.created_at,
  );
}

/* 프롬프트 안의 줄 이름표. diff의 것과 한 글자 다르다(`Line: 12`가 아니라
 * `Line 12`) — 두 형식은 Orca에서도 다른 손이 쓴다. */
function mdNoteWhere(note) {
  return note.start_line != null && note.start_line !== note.line_number
    ? `Lines ${note.start_line}-${note.line_number}`
    : `Line ${note.line_number}`;
}

/* 인용은 긁은 글자가 있으면 그것, 없으면 원본의 그 줄들 — 여덟 줄이 넘으면 앞
 * 넷과 뒤 넷만 남기고 가운데를 접는다. 모든 줄은 `> `를 쓴다. */
function mdNoteExcerpt(note, lines) {
  const held =
    note.selected_text
      ? note.selected_text.split("\n")
      : lines.slice(Math.max(0, (note.start_line ?? note.line_number) - 1), note.line_number);
  const shown =
    held.length <= MD_NOTE_EXCERPT_MAX_LINES
      ? held
      : [
          ...held.slice(0, MD_NOTE_EXCERPT_EDGE_LINES),
          "...",
          ...held.slice(-MD_NOTE_EXCERPT_EDGE_LINES),
        ];
  return shown.map((line) => `> ${line}`).join("\n");
}

/* 몸통은 따옴표 안에 들어가므로 네 글자가 제 모습을 잃는다 — Orca의 순서
 * 그대로 역슬래시가 먼저다.
 *
 * `formatDiffNote`가 같은 네 줄을 제 안에 품고 있는 것은 그 줄들이 프로토콜이라
 * 게이트가 **그 함수의 블록 안에서** 읽기 때문이다(main.rs
 * `a_note_travels_in_the_words_orca_sends`). 옮겨 오면 그 게이트가 깨지므로 여기
 * 한 벌을 따로 둔다 — 둘이 어긋나지 않는지는 하네스가 두 손의 결과를 맞대어
 * 지킨다. */
function escapeNoteBody(body) {
  return body
    .split("\\").join("\\\\")
    .split('"').join('\\"')
    .split("\r").join("\\r")
    .split("\n").join("\\n");
}

/* agent가 받는 말. 파일마다 머리말이 한 번 서고, 그 아래로 메모들이 빈 줄로
 * 갈린다. 이름표(`File:`/`Source:`/`Excerpt:`/`User comment:`)는 번역하지
 * 않는다 — 프로토콜이고, diff의 노트가 같은 이유로 그렇다. */
function formatMdReviewNotes(notes, content) {
  const lines = (content ?? "").split("\n");
  const grouped = new Map();
  for (const note of sortMdReviewNotes(notes)) {
    const held = grouped.get(note.file_path) ?? [];
    held.push(note);
    grouped.set(note.file_path, held);
  }
  return [...grouped]
    .map(([path, held]) => {
      const said = held.map((note) =>
        [
          mdNoteWhere(note),
          "Excerpt:",
          mdNoteExcerpt(note, lines),
          `User comment: "${escapeNoteBody(note.body)}"`,
        ].join("\n"),
      );
      return [`File: ${path}`, "Source: markdown", "", said.join("\n\n")].join("\n");
    })
    .join("\n\n");
}

/* ---- 여백의 메모(1-g46) ----
 *
 * Orca의 프리뷰 노트는 아래 어딘가의 목록이 아니라 **그 블록 옆**에 산다
 * (MarkdownPreview `wrapAnnotatedBlock`): 최상위 블록마다 오른쪽 여백
 * 컬럼이 서고, + 는 스치면 나타나고, 카드는 제 블록의 옆에 쌓인다. 1-g43이
 * 세웠던 하단 스트립은 실측이 아니라 이 창의 창작이었으므로 여기서 걷는다. */

/* 최상위 블록마다 여백 한 칸. 끝 줄은 다음 블록의 출생 줄 바로 앞 — 블록
 * 사이 빈 줄까지 이 블록의 몫이 되어, 어떤 줄의 메모도 자리 잃지 않는다.
 * 코드 울타리는 figure로 옷을 입은 뒤라 출생 줄을 한 겹 안에서 찾는다. */
function railMdBlocks(page, text) {
  const last = text.split("\n").length;
  const blocks = [...page.children];
  for (const [at, node] of blocks.entries()) {
    const bornOf = (one) =>
      Number(one?.dataset?.line ?? one?.querySelector?.("[data-line]")?.dataset.line ?? NaN);
    const from = bornOf(node);
    if (!Number.isFinite(from)) continue;
    const ahead = blocks
      .slice(at + 1)
      .map(bornOf)
      .find((line) => Number.isFinite(line));
    const till = ahead ? Math.max(from, ahead - 1) : last;
    const seat = document.createElement("div");
    seat.className = "mdview-note-block";
    seat.dataset.noteFrom = String(from);
    seat.dataset.noteTill = String(till);
    const rail = document.createElement("div");
    rail.className = "mdview-note-rail";
    const add = document.createElement("button");
    add.type = "button";
    add.className = "mdview-note-add";
    add.innerHTML = icon("plus");
    add.dataset.tip = t("mdview.note", "AI 메모 추가");
    add.setAttribute("aria-label", t("mdview.note", "AI 메모 추가"));
    const stack = document.createElement("div");
    stack.className = "mdview-note-stack";
    rail.append(add, stack);
    node.replaceWith(seat);
    seat.append(node, rail);
  }
}

/* 어느 블록의 여백인가 — 메모의 줄이 낀 블록. */
function mdNoteBlockOf(host, line) {
  return [...host.querySelectorAll(".mdview-note-block")].find(
    (seat) =>
      Number(seat.dataset.noteFrom) <= line && line <= Number(seat.dataset.noteTill),
  );
}

/* 쓰는 자리는 그 블록의 여백이다 — diff의 노트가 쓰는 그 작곡가를 + 아래
 * 앉힌다(Enter 저장, Shift+Enter 줄바꿈, Escape 취소도 거기서 온다). 선택이
 * 연 경우 긁은 글자가 인용으로 실리고, + 가 연 경우 인용은 원본 줄들이
 * 대신한다(mdNoteExcerpt의 폴백 — 블록 전체가 곧 인용이다). */
function openMdReviewNoteEditor(tab, text, where) {
  const host = docHost(tab.pane, "mdview");
  const seat = mdNoteBlockOf(host, where.line_number);
  if (!seat) return;
  closeMdReviewNoteEditor(host);
  host._mdComposeAt = seat;
  const box = document.createElement("div");
  box.className = "mdview-note-railseat";
  box.appendChild(
    noteComposer({
      initial: "",
      onCancel: () => closeMdReviewNoteEditor(host),
      onSave: (body) => {
        addMdReviewNote(tab, {
          ...where,
          file_path: tab.path,
          ...(text ? { selected_text: text } : {}),
          body,
          created_at: Date.now(),
        });
        closeMdReviewNoteEditor(host);
        paintMdReviewNotes(tab, host);
      },
    }),
  );
  seat.querySelector(".mdview-note-add").after(box);
  seat.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

function closeMdReviewNoteEditor(host) {
  host._mdComposeAt = null;
  for (const box of host.querySelectorAll(".mdview-note-railseat")) box.remove();
}

function addMdReviewNote(tab, note) {
  mdReviewNotesOf(tab).push(note);
  rememberMdReviewNotes(tab);
}

function dropMdReviewNote(tab, note) {
  tab.reviewNotes = mdReviewNotesOf(tab).filter((one) => one !== note);
  rememberMdReviewNotes(tab);
}

/* 카드 하나: 줄 이름표와 손들의 알약(1-g47 — Orca DiffCommentCard의
 * actions-pill 실측 순서: 복사→전송→수정→삭제), 긁은 글의 인용, 남긴 말.
 * 손들은 diff 노트의 그 알약 단추(`note-card-act`)를 그대로 입고, 눌림을 제
 * 안에서 끝낸다 — 블록 클릭(카드를 부르는 손)과 섞이지 않도록. 지금 가리키는
 * 카드는 is-active를, 방금 불린 카드는 is-attention(0.9s 펄스)을 입는다. */
function mdNoteCard(tab, host, note) {
  const card = document.createElement("div");
  card.className = "mdview-note-card";
  card.classList.toggle("is-active", host._mdActiveNote === note);
  card.classList.toggle("is-attention", host._mdAttentionNote === note);
  const head = document.createElement("div");
  head.className = "mdview-note-head";
  const line = document.createElement("span");
  line.className = "mdview-note-line";
  line.textContent = noteLineLabel(note);
  const acts = document.createElement("span");
  acts.className = "note-card-acts";
  const act = (name, said, extra, run) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = `note-card-act${extra ? ` ${extra}` : ""}`;
    button.innerHTML = icon(name);
    button.dataset.tip = said;
    button.setAttribute("aria-label", said);
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      run(event);
    });
    acts.appendChild(button);
  };
  // 복사는 잠깐 확인의 얼굴(check)이 됐다가 돌아온다 — Orca 실측 1600ms.
  const copiedNow = host._mdCopiedNote === note;
  act(
    copiedNow ? "check" : "copy",
    copiedNow
      ? t("mdview.notesCopied", "복사되었습니다")
      : t("mdview.notesCopy", "agent 용 메모 복사"),
    "mdview-note-copy",
    () => {
      void clipboardText.write(formatMdReviewNotes([note], tab.text ?? ""));
      clearTimeout(host._mdCopiedTimer);
      host._mdCopiedNote = note;
      paintMdReviewNotes(tab, host);
      host._mdCopiedTimer = setTimeout(() => {
        host._mdCopiedNote = null;
        if (host._mdviewTab === tab) paintMdReviewNotes(tab, host);
      }, MD_NOTE_CARD_COPIED_MS);
    },
  );
  // 이 메모 하나만 보낸다 — 같은 피커, 같은 규칙(전달되면 보낸 것만 떠난다).
  act("send", t("mdview.notesSend", "agent 에 보내기"), "mdview-note-send", (event) => {
    void openSendToAgent(
      event.currentTarget,
      formatMdReviewNotes([note], tab.text ?? ""),
      () => {
        dropMdReviewNote(tab, note);
        if (host._mdviewTab === tab) paintMdReviewNotes(tab, host);
      },
      { submit: false },
    );
  });
  // 수정: 몸이 작곡가로 바뀐다 — diff 카드의 그 관용(같은 말이면 저장하지
  // 않는 것도 작곡가의 계약이다).
  act("pencil", t("review.edit", "노트 수정"), "mdview-note-edit", () => {
    acts.hidden = true;
    body.replaceWith(
      noteComposer({
        initial: note.body,
        onCancel: () => paintMdReviewNotes(tab, host),
        onSave: (text) => {
          note.body = text;
          rememberMdReviewNotes(tab);
          paintMdReviewNotes(tab, host);
        },
      }),
    );
  });
  act("trash", t("review.delete", "노트 삭제"), "mdview-note-del", () => {
    dropMdReviewNote(tab, note);
    paintMdReviewNotes(tab, host);
  });
  head.append(line, acts);
  const quote = document.createElement("div");
  quote.className = "mdview-note-quote";
  quote.textContent = mdNoteQuote(note.selected_text);
  quote.hidden = !note.selected_text;
  const body = document.createElement("div");
  body.className = "mdview-note-body";
  body.textContent = note.body;
  card.append(head, quote, body);
  return card;
}

/* 메모를 저마다의 블록 여백에 분배한다 — 목록이 아니라 지면 위의 자리다.
 * 툴바의 셈 단추는 몇인지 말하고, 누르면 첫 메모의 블록으로 데려간다. */
function paintMdReviewNotes(tab, host) {
  const notes = sortMdReviewNotes(mdReviewNotesOf(tab));
  const toggle = host.querySelector(".mdview-notes-toggle");
  toggle.hidden = notes.length === 0;
  toggle.textContent = t("mdview.notes", "메모 {{n}}", { n: String(notes.length) });
  host.querySelector(".mdview-notes-send").hidden = notes.length === 0;
  host.querySelector(".mdview-notes-copy").hidden = notes.length === 0;
  // 복사했다는 말은 잠깐만 서 있는다 — 브라우저 판의 배너가 쓰는 그 시한 관용구.
  host.querySelector(".mdview-notes-copy").textContent =
    Date.now() < (tab.mdNotesCopiedUntil ?? 0)
      ? t("mdview.notesCopied", "복사되었습니다")
      : t("mdview.notesCopy", "agent 용 메모 복사");
  for (const seat of host.querySelectorAll(".mdview-note-block")) {
    const from = Number(seat.dataset.noteFrom);
    const till = Number(seat.dataset.noteTill);
    const held = notes.filter(
      (note) => from <= note.line_number && note.line_number <= till,
    );
    seat.classList.toggle("has-notes", held.length > 0);
    seat
      .querySelector(".mdview-note-stack")
      .replaceChildren(...held.map((note) => mdNoteCard(tab, host, note)));
  }
}

/* 부른 카드에 0.9초의 눈길 — 다시 부르면 눈길도 처음부터(Orca 실측: rAF로
 * 내려놓았다가 다시 얹는다). */
function mdPulseNote(tab, host, note) {
  clearTimeout(host._mdPulseTimer);
  host._mdAttentionNote = null;
  paintMdReviewNotes(tab, host);
  requestAnimationFrame(() => {
    host._mdAttentionNote = note;
    paintMdReviewNotes(tab, host);
    host._mdPulseTimer = setTimeout(() => {
      host._mdAttentionNote = null;
      if (host._mdviewTab === tab) paintMdReviewNotes(tab, host);
    }, MD_NOTE_PULSE_MS);
  });
}

/* 메모의 블록으로 — 판이 부드럽게 옮겨 가고, 그 카드가 눈길을 받는다. */
function mdJumpToNote(tab, host, note) {
  const seat = mdNoteBlockOf(host, note.line_number);
  if (!seat) return;
  host._mdActiveNote = note;
  seat.scrollIntoView({ behavior: "smooth", block: "center" });
  mdPulseNote(tab, host, note);
}

function copyMdReviewNotes(tab, host) {
  const notes = mdReviewNotesOf(tab);
  if (notes.length === 0) return;
  // 인용을 뜰 원본은 탭이 이미 쥐고 있다 — 파일을 다시 읽지 않는다.
  void clipboardText.write(formatMdReviewNotes(notes, tab.text ?? ""));
  tab.mdNotesCopiedUntil = Date.now() + MD_NOTES_COPIED_MS;
  paintMdReviewNotes(tab, host);
  // 그 말을 거둘 손이 없으면 확인은 영영 남는다.
  setTimeout(() => {
    if (host._mdviewTab === tab) paintMdReviewNotes(tab, host);
  }, MD_NOTES_COPIED_MS);
}

/* 메모를 에이전트의 입력까지 보낸다(1-g44) — Orca의 ReviewNotesSendMenu가
 * 하는 그 일을, 이 창은 grab이 이미 걷는 길(`openSendToAgent`)로 한다:
 * 대상 고르기, 새 에이전트 열기, 그리고 **입력까지만** — Enter는 사람 몫
 * (1-g5의 규칙 그대로). 전달되면 보낸 메모만 떠난다. */
async function sendMdReviewNotes(tab, host, button) {
  // 그 시점의 사본으로 — mdReviewNotesOf는 살아 있는 배열을 주므로, 피커가
  // 뜬 사이에 적힌 메모가 이 목록으로 스며들면 아래 filter가 agent가 보지
  // 못한 말까지 걷어 간다.
  const notes = [...mdReviewNotesOf(tab)];
  if (notes.length === 0) return;
  await openSendToAgent(
    button,
    formatMdReviewNotes(notes, tab.text ?? ""),
    () => {
      // 보낸 말만 떠난다 — 전송 중에 새로 적힌 메모는 agent가 못 본 지시다
      // (diff 노트의 `clear_delivered`와 같은 결).
      tab.reviewNotes = mdReviewNotesOf(tab).filter((held) => !notes.includes(held));
      if (host._mdviewTab === tab) paintMdReviewNotes(tab, host);
    },
    { submit: false },
  );
}

/* 판을 다시 채운다 — 새로고침 단추와, 원본이 저장된 순간이 부른다. */
async function loadMarkdownPreview(tab) {
  let opened;
  try {
    opened = await invoke("read_text_file", { path: tab.path });
  } catch (error) {
    showError(`${tab.path}: ${error}`);
    return;
  }
  tab.text = opened.text;
  if (!stillShowing(tab)) return;
  paintMdView(tab);
  // Range는 DOM에 묶인다 — 새로 조립된 판 위에서는 옛 Range가 아무것도 가리키지
  // 않으므로, 찾고 있던 질의는 새 판에서 다시 건다(1-g38).
  if (tab.docFind === true && tab.docFindQuery) {
    applyDocSearch(tab, docHost(tab.pane, "mdview"));
  }
}

/* 미리보기 문. 이미 선 판이 있으면 그 판으로 갈 뿐 두 번 읽지 않고, 없으면
 * 이미지 뷰어가 하는 그대로 먼저 읽고 나서 탭을 세운다 — 읽지 못하는 파일로
 * 빈 탭을 만들지 않기 위해서다. */
async function openMarkdownPreview(path, opts = {}) {
  return openTextViewer("mdview", path, opts);
}

async function openTextViewer(kind, path, opts) {
  const id = `${kind}:${path}`;
  const held = tabs.find((tab) => tab.id === id);
  if (held && !opts.prepareOnly) {
    setActiveTab(held.id);
    return;
  }
  let opened;
  try {
    opened = await invoke("read_text_file", { path });
  } catch (error) {
    sayUnopened(path, error, opts);
    return;
  }
  const tab = {
    id, kind, path,
    ...(kind === "csv" ? { csvText: opened.text } : { text: opened.text }),
    preview: Boolean(opts.preview),
  };
  if (opts.prepareOnly) return tab;
  openTab(tab);
}

/* 저장은 파생된 판의 사실도 바꾼다 — 같은 파일을 보고 있는 판이 있으면 다시
 * 읽어 온다: 미리보기(1-g36), 표(1-g39), 노트북(1-g40). 저장 문 하나가 이
 * 하나를 부르고, 새 판이 생기면 여기에 한 줄이 는다. */
function refreshDerivedViewsOf(path) {
  const preview = tabs.find((tab) => tab.kind === "mdview" && tab.path === path);
  if (preview) void loadMarkdownPreview(preview);
  const sheet = tabs.find((tab) => tab.kind === "csv" && tab.path === path);
  if (sheet) void loadCsvSheet(sheet);
  const book = tabs.find((tab) => tab.kind === "ipynb" && tab.path === path);
  if (book) void loadIpynbBook(book);
}

/* ---- separated values ----
 *
 * Orca's `CsvViewer` spot. A real split, not `line.split(",")`: a quoted
 * field can hold the separator, a newline and a doubled quote, and a viewer
 * that ignores that shows a table with the columns shifted from the first
 * quoted comma onward — wrong in a way that looks like data.
 *
 * 판은 둘이다(1-g39): 파일 뷰어 안의 작은 표(`paintTable`, 500줄 상한)와, 제 탭으로
 * 서는 시트(`paintCsvView` — 고정 줄 높이로 창을 넓혀 백만 줄도 스크롤한다).
 * 가르는 기계는 하나뿐이다: 두 벌의 파서는 같은 파일을 두 가지로 읽는다. */
const CSV_ROW_CAP = 500;

/* 한 대의 파서. 인용 안의 `""`는 따옴표 한 개이고, 따옴표는 칸의 첫 글자일 때만
 * 인용을 연다 — `a"b`의 것은 글자다. CRLF는 한 번의 끊김이고, 맨 앞의 BOM은
 * 글자가 아니라 표식이라 첫 칸의 이름에 섞이지 않는다. 가장 넓은 줄의 칸 수도
 * 함께 세어 둔다: 짧은 줄은 표에서 빈 칸으로 메워져야 한다. */
function parseCsvText(source, delimiter = ",") {
  const len = source.length;
  let at = source.charCodeAt(0) === CSV_BOM ? 1 : 0;
  const delim = typeof delimiter === "string" && delimiter.length === 1 ? delimiter.charCodeAt(0) : -1;
  const rows = [];
  let row = [];
  let maxColumns = 0;

  while (at < len) {
    let field = "";
    let c = source.charCodeAt(at);
    if (c === 34) {
      let start = at + 1;
      for (;;) {
        const q = source.indexOf('"', start);
        if (q === -1) {
          field += source.slice(start);
          at = len;
          break;
        }
        if (source.charCodeAt(q + 1) === 34) {
          field += source.slice(start, q + 1);
          start = q + 2;
          continue;
        }
        field += source.slice(start, q);
        at = q + 1;
        break;
      }
      if (at === len) {
        if (field !== "" || row.length > 0) row.push(field);
        break;
      }
      c = source.charCodeAt(at);
    }
    if (c !== delim && c !== 10 && c !== 13) {
      let i = at + 1;
      while (i < len) {
        c = source.charCodeAt(i);
        if (c === delim || c === 10 || c === 13) break;
        i += 1;
      }
      field += source.slice(at, i);
      at = i;
    }
    row.push(field);
    if (at === len) break;
    if (c === delim) {
      at += 1;
      if (at === len) row.push("");
    } else {
      // A CRLF is one ending, not two — counted as two it puts an empty row
      // between every pair of real ones.
      at += c === 13 && source.charCodeAt(at + 1) === 10 ? 2 : 1;
      rows.push(row);
      if (row.length > maxColumns) maxColumns = row.length;
      row = [];
    }
  }
  if (row.length > 0) {
    rows.push(row);
    if (row.length > maxColumns) maxColumns = row.length;
  }
  return { rows, maxColumns };
}

/* 파일 뷰어의 작은 표가 부르는 문 — 줄만 필요하다. */
function parseSeparated(text, separator) {
  return parseCsvText(text, separator).rows;
}

function paintTable(body, text, tabbed) {
  const rows = parseSeparated(text, tabbed ? "\t" : ",");
  if (rows.length === 0) return;
  const table = document.createElement("table");
  table.className = "md-table";
  for (const [index, cells] of rows.slice(0, CSV_ROW_CAP).entries()) {
    const row = document.createElement("tr");
    for (const cell of cells) {
      // The first row heads the table. Every separated file a person opens in
      // a viewer has one, and a table with no header reads as data with the
      // labels missing rather than as a file that had none.
      const node = document.createElement(index === 0 ? "th" : "td");
      node.textContent = cell;
      row.appendChild(node);
    }
    table.appendChild(row);
  }
  body.appendChild(table);
  if (rows.length > CSV_ROW_CAP) {
    const more = document.createElement("div");
    more.className = "file-line file-line--more";
    more.textContent = t("file.more", "… {{count}}줄 더 (뷰어 상한)", {
      count: rows.length - CSV_ROW_CAP,
    });
    body.appendChild(more);
  }
}

/* 냄새를 맡을 첫 줄: 앞의 64KiB 안에서 처음으로 빈칸이 아닌 줄. 빈 줄로 시작하는
 * 파일이 드물지 않고, 빈 줄에는 셀 구분자가 없다. */
function firstCsvLine(text) {
  const limit = Math.min(text.length, CSV_SNIFF_LIMIT);
  let start = 0;
  let blank = true;
  for (let at = 0; at < limit; at += 1) {
    const code = text.charCodeAt(at);
    if (code === 13 || code === 10) {
      if (!blank) return text.slice(start, at);
      if (code === 13 && text.charCodeAt(at + 1) === 10) at += 1;
      start = at + 1;
      continue;
    }
    if (!CSV_BLANKS.has(code)) blank = false;
  }
  return blank ? "" : text.slice(start, limit);
}

/* 무엇으로 갈린 파일인가. 이름이 `.tsv`라고 말하면 그 말이 이긴다 — 사람이 붙인
 * 이름은 내용보다 확실한 선언이다. 그 밖에는 첫 줄에서 인용 밖의 탭과 쉼표를
 * 세어 더 많은 쪽을 고른다: 인용 안의 탭은 값이지 구분자가 아니다. */
function sniffCsvDelimiter(path, text) {
  if (path.toLowerCase().endsWith(".tsv")) return "\t";
  const held = text.charCodeAt(0) === CSV_BOM ? text.slice(1) : text;
  const line = firstCsvLine(held);
  let tabs = 0;
  let commas = 0;
  let quoted = false;
  for (let at = 0; at < line.length; at += 1) {
    const c = line[at];
    if (c === '"') {
      if (quoted && line[at + 1] === '"') {
        at += 1;
        continue;
      }
      quoted = !quoted;
      continue;
    }
    if (quoted) continue;
    if (c === "\t") tabs += 1;
    else if (c === ",") commas += 1;
  }
  return tabs > commas ? "\t" : ",";
}

/* 칸의 너비: 글자 수에 글자폭을 곱하고 여백을 더해 죈다. 머리줄과 앞의 200줄만
 * 재는 것은 폭을 알자고 파일 전체를 훑을 수는 없어서고, 아무 줄도 닿지 않은
 * 칸은 가장 좁은 폭으로 선다. */
function csvColumnWidths(rows, maxColumns) {
  const widths = new Array(maxColumns).fill(CSV_MIN_COL_PX);
  const sampled = Math.min(rows.length, CSV_WIDTH_SAMPLE_ROWS + 1);
  for (let row = 0; row < sampled; row += 1) {
    const cells = rows[row];
    for (let column = 0; column < cells.length; column += 1) {
      const wide = Math.min(
        CSV_MAX_COL_PX,
        Math.max(CSV_MIN_COL_PX, cells[column].length * CSV_CHAR_PX + CSV_CELL_PADDING_PX),
      );
      if (wide > widths[column]) widths[column] = wide;
    }
  }
  return widths;
}

/* 한 번 읽은 파일은 한 번만 가른다 — 같은 글자가 그대로면 그때 지은 시트를
 * 그대로 쓴다(선택기 목록이 쓰는 그 `_painted` 관용구). */
function csvSheetOf(tab) {
  const text = tab.csvText ?? "";
  if (tab.csvSheet && tab.csvSheet.text === text) return tab.csvSheet;
  const delimiter = sniffCsvDelimiter(tab.path, text);
  const { rows, maxColumns } = parseCsvText(text, delimiter);
  const widths = csvColumnWidths(rows, maxColumns);
  tab.csvSheet = {
    text,
    delimiter,
    rows,
    maxColumns,
    widths,
    // 줄 번호 칸이 맨 앞에 서고, 그 뒤로 잰 너비가 차례로 선다.
    template: [
      `${CSV_ROW_NUMBER_COL_PX}px`,
      ...widths.map((wide) => `${wide}px`),
    ].join(" "),
  };
  return tab.csvSheet;
}

function buildCsvView() {
  const root = document.createElement("div");
  root.className = "csv-view";
  root.hidden = true;
  const bar = document.createElement("div");
  bar.className = "csv-toolbar";
  const name = document.createElement("span");
  name.className = "csv-name";
  const gap = document.createElement("span");
  gap.className = "csv-gap";
  const dims = document.createElement("span");
  dims.className = "csv-dims";
  const raw = document.createElement("button");
  raw.type = "button";
  raw.className = "csv-raw";
  raw.textContent = t("csv.raw", "원본 열기");
  bar.append(name, gap, dims, raw);
  const body = document.createElement("div");
  body.className = "csv-body";
  const sheet = document.createElement("div");
  sheet.className = "csv-sheet";
  sheet.setAttribute("role", "table");
  const head = document.createElement("div");
  head.className = "csv-head";
  head.setAttribute("role", "row");
  const slice = document.createElement("div");
  slice.className = "csv-slice";
  sheet.append(head, slice);
  const empty = document.createElement("div");
  empty.className = "csv-empty";
  empty.hidden = true;
  empty.dataset.i18n = "csv.empty";
  empty.textContent = t("csv.empty", "빈 파일");
  body.append(sheet, empty);
  root.append(bar, buildDocFindBar(() => root._csvTab), body);
  return root;
}

/* 그룹≠0의 판은 템플릿의 clone이라 리스너가 없다 — 미리보기 판과 같은 관용구. */
function wireCsvHost(host) {
  if (host._csvWired) return;
  host._csvWired = true;
  host.querySelector(".csv-raw").addEventListener("click", () => {
    const tab = host._csvTab;
    if (tab) void openFile(tab.path);
  });
  // 스크롤은 창을 옮길 뿐이다 — 머리줄도 너비도 그대로이므로 조각만 다시 그린다.
  host.querySelector(".csv-body").addEventListener(
    "scroll",
    () => {
      const tab = host._csvTab;
      if (tab) paintCsvSlice(tab, host);
    },
    { passive: true },
  );
}

function paintCsvView(tab) {
  const host = docHost(tab.pane, "csv");
  wireCsvHost(host);
  host._csvTab = tab;
  host.querySelector(".csv-name").textContent = basename(tab.path);
  const sheet = csvSheetOf(tab);
  const board = host.querySelector(".csv-sheet");
  const empty = sheet.rows.length === 0;
  host.querySelector(".csv-empty").hidden = !empty;
  board.hidden = empty;
  const dims = host.querySelector(".csv-dims");
  if (empty) {
    dims.textContent = "";
    return;
  }
  // 머리줄은 첫 줄이다 — 사람이 뷰어로 여는 표에는 대개 이름줄이 있고, 이름
  // 없는 표는 이름이 빠진 데이터로 읽힌다.
  dims.textContent = t("csv.dims", "{{rows}} × {{columns}}", {
    rows: Math.max(0, sheet.rows.length - 1).toLocaleString(),
    columns: sheet.maxColumns.toLocaleString(),
  });
  const head = host.querySelector(".csv-head");
  if (head._painted !== sheet) {
    head._painted = sheet;
    head.style.gridTemplateColumns = sheet.template;
    head.replaceChildren();
    const corner = document.createElement("div");
    corner.className = "csv-rownum csv-rownum--head";
    corner.setAttribute("role", "columnheader");
    corner.textContent = "#";
    head.appendChild(corner);
    for (let column = 0; column < sheet.maxColumns; column += 1) {
      const cell = document.createElement("div");
      cell.className = "csv-cell csv-cell--head";
      cell.setAttribute("role", "columnheader");
      cell.textContent = sheet.rows[0][column] ?? "";
      head.appendChild(cell);
    }
  }
  paintCsvSlice(tab, host);
}

/* 보이는 만큼만 그린다.
 *
 * 줄 높이가 고정이라 어디까지 왔는지는 나눗셈 한 번이다: 위아래로 열두 줄을 더
 * 그려 두고, 그리지 않은 줄들의 자리는 위아래 여백이 대신 차지한다 — 스크롤
 * 막대는 파일 전체의 길이를 그대로 말한다. */
function paintCsvSlice(tab, host) {
  const sheet = csvSheetOf(tab);
  if (sheet.rows.length === 0) return;
  const body = host.querySelector(".csv-body");
  const slice = host.querySelector(".csv-slice");
  const count = sheet.rows.length - 1;
  const room = Math.ceil(body.clientHeight / CSV_ROW_HEIGHT) + CSV_OVERSCAN * 2;
  const first = Math.min(
    Math.max(0, Math.floor(body.scrollTop / CSV_ROW_HEIGHT) - CSV_OVERSCAN),
    Math.max(0, count - 1),
  );
  const last = Math.min(count, first + room);
  // 같은 시트의 같은 창이면 다시 그릴 것이 없다 — 스크롤 한 번에 수십 줄을
  // 다시 짓는 일은 스크롤이 하는 일 중 가장 비싼 것이다.
  const frame = `${first}:${last}`;
  if (slice._sheet === sheet && slice._frame === frame) return;
  slice._sheet = sheet;
  slice._frame = frame;
  slice.style.paddingTop = `${first * CSV_ROW_HEIGHT}px`;
  slice.style.paddingBottom = `${(count - last) * CSV_ROW_HEIGHT}px`;
  const held = document.createDocumentFragment();
  for (let at = first; at < last; at += 1) {
    const cells = sheet.rows[at + 1];
    const row = document.createElement("div");
    row.className = "csv-row";
    row.setAttribute("role", "row");
    row.style.gridTemplateColumns = sheet.template;
    const number = document.createElement("div");
    number.className = "csv-rownum";
    number.setAttribute("role", "rowheader");
    number.textContent = String(at + 1);
    row.appendChild(number);
    for (let column = 0; column < sheet.maxColumns; column += 1) {
      const cell = document.createElement("div");
      cell.className = "csv-cell";
      cell.setAttribute("role", "cell");
      // 짧은 줄은 빈 칸으로 메운다 — 칸이 밀리면 표가 거짓말을 한다.
      cell.textContent = cells[column] ?? "";
      row.appendChild(cell);
    }
    held.appendChild(row);
  }
  slice.replaceChildren(held);
  // The cells just drawn take the find's wash, if a search stands (`paintCsvFind`).
  if (tab.csvFindHits?.length) paintCsvFind(tab, host);
}

/* ---- 표에서 찾기 (t-116954) ----
 *
 * 표 탭은 보이는 줄만 그린다(`paintCsvSlice`). DOM을 훑는 문서 찾기는 그려진
 * 조각만 보았고, 그래서 화면 밖 줄의 값을 말없이 「일치 없음」이라고 했다 —
 * 1 MiB 표의 19,162번째 줄 값을 두 엔진 모두 0개로 셌다(t-116954 측정).
 * 표는 그래서 시트에서 찾는다: 모든 칸의 글자에서 일치를 세고, 걸음은 그
 * 줄로 스크롤해 조각을 그린 뒤, 그려진 칸에만 Range를 건다. 줄 번호 칸은 표의
 * 내용이 아니라서 찾지 않는다. 대소문자를 가리지 않는 것과 세는 한도(넘으면
 * 「5000+」)는 다른 찾기와 같다. */
function csvFindHits(sheet, query) {
  const needle = query.toLowerCase();
  const hits = [];
  for (let row = 0; row < sheet.rows.length; row += 1) {
    const cells = sheet.rows[row];
    for (let column = 0; column < cells.length; column += 1) {
      const said = String(cells[column] ?? "").toLowerCase();
      for (let at = said.indexOf(needle); at !== -1; at = said.indexOf(needle, at + needle.length)) {
        hits.push({ row, column, from: at, to: at + needle.length });
        if (hits.length >= FIND_MAX) return hits;
      }
    }
  }
  return hits;
}

function csvFindCount(hits) {
  return hits.length >= FIND_MAX ? `${FIND_MAX}+` : hits.length;
}

/* The wash on the cells drawn now: the head row is always drawn, the rest only
 * while its row is in the slice. A sheet re-read under a standing search (the
 * file changed on disk) is searched again first, so no match points into a
 * cell's old text. */
function paintCsvFind(tab, host) {
  const sheet = csvSheetOf(tab);
  if (tab.csvFindSheet !== sheet) {
    const query = boundedQuery(tab.docFindQuery, DOC_SEARCH_QUERY_MAX_BYTES);
    tab.csvFindHits = query ? csvFindHits(sheet, query) : [];
    tab.csvFindSheet = sheet;
    tab.docFindIndex = -1;
  }
  const head = host.querySelector(".csv-head");
  const slice = host.querySelector(".csv-slice");
  const first = Number((slice._frame ?? "0:0").split(":")[0]);
  const ranges = [];
  let active = null;
  (tab.csvFindHits ?? []).forEach((hit, at) => {
    // A row's cells follow its number cell, and the head's follow its corner.
    const cell = hit.row === 0
      ? head.children[hit.column + 1]
      : slice.children[hit.row - 1 - first]?.children[hit.column + 1];
    const text = cell?.firstChild;
    if (!text || text.nodeType !== Node.TEXT_NODE || text.length < hit.to) return;
    const range = document.createRange();
    range.setStart(text, hit.from);
    range.setEnd(text, hit.to);
    ranges.push(range);
    if (at === tab.docFindIndex) active = range;
  });
  tab.csvFindActive = active;
  if (ranges.length > 0) docSearchRanges.set(tab.id, ranges);
  else docSearchRanges.delete(tab.id);
  paintDocSearch();
}

/* One step: to the match's row, below the head that stays on top, and then to
 * its cell across. The slice is drawn at once rather than on the scroll's own
 * event, so the cell the step lands on is washed in the same task. */
function moveCsvMatch(tab, host, direction) {
  const hits = tab.csvFindHits ?? [];
  if (hits.length === 0) return;
  const cur = tab.docFindIndex ?? -1;
  tab.docFindIndex = ((cur >= 0 ? cur : direction === 1 ? -1 : 0) + direction + hits.length) % hits.length;
  const hit = hits[tab.docFindIndex];
  const body = host.querySelector(".csv-body");
  if (hit.row > 0) {
    const top = (hit.row - 1) * CSV_ROW_HEIGHT;
    const room = body.clientHeight - CSV_ROW_HEIGHT;
    if (top < body.scrollTop || top + CSV_ROW_HEIGHT > body.scrollTop + room) {
      body.scrollTop = Math.max(0, top - Math.floor((room - CSV_ROW_HEIGHT) / 2));
    }
  }
  paintCsvSlice(tab, host);
  paintCsvFind(tab, host);
  paintDocFindCount(tab, host, csvFindCount(hits));
  tab.csvFindActive?.startContainer.parentElement?.scrollIntoView({ block: "nearest", inline: "nearest" });
}

/* 표의 문. 이미 선 판이 있으면 그 판으로 갈 뿐이고, 없으면 먼저 읽고 나서 탭을
 * 세운다 — 미리보기 탭과 같은 예절이다(1-g36). */
async function openCsv(path, opts = {}) {
  return openTextViewer("csv", path, opts);
}

/* 디스크의 글자가 바뀌면 표도 다시 갈린다 — 저장이 부른다. */
async function loadCsvSheet(tab) {
  let opened;
  try {
    opened = await invoke("read_text_file", { path: tab.path });
  } catch (error) {
    showError(`${tab.path}: ${error}`);
    return;
  }
  tab.csvText = opened.text;
  if (stillShowing(tab)) paintCsvView(tab);
}

/* ---- Skills: a shared, keyed document surface ---- */
/* 스킬·MCP (2026-11-06, the person: 「codex에서 a 스킬 설치하고 cc에서 b 스킬
 * 설치시 gemini는 ab를 다 봐야함」, 「링크를 거는 게 아닌 공통 스킬 mcp 저장소를
 * 보게」). One page for the common store every agent in the window reads: the
 * skills, the MCP servers, and what changed. The backend's keeper
 * (`library_runtime`) keeps the store in step with every agent; this page reads
 * its report beside the skill discovery report and asks it to act. Values a
 * server is handed never reach this page — only their names. */
let skillsReport = null;
let skillsPending = null;
let skillsNeedsRescan = false;
let skillsInstallTerm = null;
let skillsOnboardingSuspended = false;
let skillsInstallWatch = null;
let libraryReport = null;
const skillsViews = new WeakMap();
const skillsBadgeWired = new WeakSet();

/* The three tabs, the three filters and the store's own root id. */
const LIBRARY_TABS = Object.freeze(["skills", "mcp", "log"]);
const LIBRARY_FILTERS = Object.freeze(["all", "attention", "own"]);
const LIBRARY_STORE_ROOT = "home-agents";
const LIBRARY_TOAST_MS = 6000;

function openSkillsView() {
  setSettingsOpen(false);
  openTab({ id: "skills", kind: "skills" });
}
function skillText(key, vars = {}) { return t(`skills.${key}`, CATALOG.ko[`skills.${key}`] ?? key, vars); }

/* The backend's refusals, by key. */
const LIBRARY_ERRORS = Object.freeze({
  "library.homeUnavailable": () => t("library.err.homeUnavailable", "사용자 홈 경로를 찾을 수 없습니다."),
  "library.storeUnreadable": () => t("library.err.storeUnreadable", "공통 저장소 파일(~/.agents/mcp.json)을 읽을 수 없습니다. JSON이 깨지지 않았는지 확인하세요."),
  "library.commandMissing": () => t("library.err.commandMissing", "그 에이전트의 명령을 PATH에서 찾지 못했습니다."),
  "library.commandTimedOut": () => t("library.err.commandTimedOut", "에이전트 명령이 제때 끝나지 않았습니다."),
  "library.listUnreadable": () => t("library.err.listUnreadable", "에이전트의 설정 파일을 읽을 수 없어 건드리지 않았습니다."),
  "library.unsupported.sse": () => t("library.err.unsupportedSse", "이 에이전트는 SSE 원격 서버를 받지 않습니다."),
  "library.notWritten": () => t("library.err.notWritten", "명령은 끝났지만 설정에 들어가지 않았습니다."),
  "library.notRemoved": () => t("library.err.notRemoved", "명령은 끝났지만 설정에서 빠지지 않았습니다."),
  "library.skillExists": () => t("library.err.skillExists", "공통 저장소에 같은 이름의 스킬이 이미 있습니다."),
  "library.skillTooLarge": () => t("library.err.skillTooLarge", "스킬 폴더가 너무 커서 공통 저장소에 복사하지 않았습니다. 프로젝트 전체나 node_modules가 든 폴더로 보입니다."),
  "library.linkNotCopied": () => t("library.err.linkNotCopied", "스킬 안에 폴더를 가리키는 링크가 있는데 Windows가 링크를 만들게 해 주지 않아 공통 저장소에 복사하지 않았습니다. 개발자 모드를 켜면 복사됩니다."),
  "library.linkNotMade": () => t("library.err.linkNotMade", "공통 저장소로 가는 링크를 만들지 못해 창의 Claude 스킬을 그대로 두었습니다. 드라이브가 링크도 정션도 받지 않거나, 경로에 % 또는 따옴표가 있습니다."),
  "library.invalidServer": () => t("library.err.invalidServer", "명령이나 http(s) 주소를 적어 주세요."),
  "library.invalidName": () => t("library.err.invalidName", "이름은 영문 소문자·숫자·-·_·.·@·/만 쓸 수 있습니다."),
  "library.invalidSkillName": () => t("library.err.invalidSkillName", "스킬 이름은 영문 소문자·숫자·-만 쓸 수 있습니다."),
  "library.pasteUnreadable": () => t("library.err.pasteUnreadable", "JSON을 읽을 수 없습니다. 괄호와 따옴표를 확인하세요."),
  "library.pasteEmpty": () => t("library.err.pasteEmpty", "붙여 넣은 내용에서 서버를 찾지 못했습니다."),
  "library.notFound": () => t("library.err.notFound", "이미 바뀌었습니다. 다시 읽어 주세요."),
  "library.noLogin": () => t("library.err.noLogin", "이 에이전트는 로그인 명령이 없습니다. 처음 쓸 때 스스로 묻습니다."),
  "library.noSkillFile": () => t("library.err.noSkillFile", "고른 폴더에 SKILL.md가 없습니다."),
  "library.cannotUndo": () => t("library.err.cannotUndo", "이 변경은 지금 되돌릴 수 없습니다(창을 다시 연 뒤에는 휴지통·백업에서)."),
  "tree.failed": () => t("library.err.trash", "휴지통으로 옮기지 못했습니다."),
  "tree.changed": () => t("library.err.trashChanged", "휴지통의 항목이 바뀌어 되살리지 못했습니다."),
});
function skillsError(error) {
  const key = String(error).replace(/^Error: /, "");
  if (LIBRARY_ERRORS[key]) return LIBRARY_ERRORS[key]();
  return key.startsWith("skills.") ? skillText(key.slice("skills.".length)) : key;
}
function skillElement(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}
function skillButton(key, click, className = "btn", vars = {}) {
  const button = skillElement("button", className, skillText(key, vars));
  button.type = "button";
  button.addEventListener("click", click);
  return button;
}
function libraryButton(label, click, className = "btn btn--sm", glyph = null) {
  const button = skillElement("button", className);
  button.type = "button";
  if (glyph) button.append(iconNode(glyph));
  button.append(document.createTextNode(label));
  button.addEventListener("click", click);
  return button;
}
function librarySwitch(on, label, change, disabled = false) {
  const button = skillElement("button", "lib-switch");
  button.type = "button";
  button.setAttribute("role", "switch");
  button.setAttribute("aria-checked", String(on));
  button.setAttribute("aria-label", label);
  button.dataset.tip = label;
  button.disabled = disabled;
  button.addEventListener("click", () => change(!on));
  return button;
}

/* Who did something, in the person's words. */
function libraryWho(id) {
  if (id === "person") return t("library.who.person", "직접");
  if (id === "store") return t("library.who.store", "공통 저장소");
  if (id === "claude-mac") return t("library.who.claudeMac", "이 Mac의 Claude Code");
  if (id === "codex-window") return t("library.who.codexWindow", "창의 Codex");
  if (id === "bundle") return t("library.who.bundle", "ZeroCode 동봉");
  return libraryReport?.agents?.find((agent) => agent.id === id)?.label ?? id;
}
/* Who a server is kept with: every agent the person kept it with, else the one it is bound to —
 * joined the way the language in force joins a list (「및」, 「、」, "and"). */
function libraryOwners(server) {
  const names = (server.kept_with?.length ? server.kept_with : [server.own]).map(libraryWho);
  return new Intl.ListFormat(activeLocaleCode(), { type: "conjunction" }).format(names);
}
function libraryAgents() {
  return (libraryReport?.agents ?? []).filter((agent) => agent.present);
}

/* ---- the skeleton ---------------------------------------------------------- */
function buildSkillsView() {
  const view = skillElement("section", "file-view skills-view");
  view.dataset.keyboardOwner = "true";
  view.hidden = true;
  // docHost clones templates, so listeners are wired on the actual host below.
  view.innerHTML = `<div class="lib-top"><header class="lib-head"><div class="lib-titles"><p class="lib-eyebrow"></p><h1 class="lib-title"></h1><p class="lib-about"></p></div><div class="lib-acts"><button type="button" class="btn skills-onboarding-return" hidden></button><button type="button" class="lib-sync" aria-pressed="false"><span class="lib-sync-dot" aria-hidden="true"></span><span class="lib-sync-text"></span></button><button type="button" class="btn skills-rescan"></button><button type="button" class="btn btn--primary lib-add"></button></div></header>
    <div class="lib-agents"></div><div class="lib-tabs" role="tablist"></div><div class="lib-attention"></div>
    <div class="skills-required" hidden></div><div class="skills-bundled" hidden></div><p class="skills-error" role="alert" hidden></p><p class="skills-plan-status" role="status" hidden></p><p class="skills-native-status" role="status" hidden></p>
    <div class="lib-tools"><label class="lib-search"><span class="lib-search-glyph" aria-hidden="true"></span><input type="search" class="skills-search" autocomplete="off"/></label><div class="lib-filters" role="group"></div><span class="skills-total" role="status"></span></div></div>
    <div class="lib-body"><div class="lib-list skills-card-list"><div class="lib-first-call" hidden></div><div class="lib-part" data-part="skills" role="list"></div><div class="lib-part" data-part="mcp" role="list" hidden></div><div class="lib-part" data-part="log" role="list" hidden></div><p class="lib-empty skills-empty" hidden></p></div><aside class="lib-detail skills-detail"><p class="skills-detail-empty"></p><div class="skills-detail-content" hidden></div></aside></div>
    <div class="lib-scrim" hidden></div><div class="lib-toast" role="status" aria-live="polite"></div>`;
  return view;
}

function wireSkillsView(view) {
  if (skillsViews.has(view)) return skillsViews.get(view);
  const state = {
    tab: "skills", query: "", filter: "all", selected: { skills: null, mcp: null }, generation: 0,
    detailOpen: false, language: null, painted: null, toastTimer: 0, toastUndo: null,
    rows: { skills: new Map(), mcp: new Map() },
  };
  skillsViews.set(view, state);
  // A new leaf can be cloned from the populated first leaf. Its cache owns
  // exactly its own rows, never dead copies of another leaf's listeners.
  for (const part of view.querySelectorAll(".lib-part")) part.replaceChildren();
  view.querySelector(".lib-filters").replaceChildren();
  view.querySelector(".skills-detail-content").replaceChildren();
  view.querySelector(".skills-detail-content").hidden = true;
  view.querySelector(".skills-detail-empty").hidden = false;
  view.querySelector(".lib-scrim").hidden = true;
  view.querySelector(".lib-scrim").replaceChildren();
  view.querySelector(".lib-search-glyph").replaceChildren(iconNode("search"));
  localizeSkillsView(view);
  const query = view.querySelector(".skills-search");
  query.addEventListener("input", () => { state.query = query.value.trim().toLowerCase(); filterLibraryList(view, state); });
  view.querySelector(".skills-onboarding-return").addEventListener("click", resumeSkillsOnboarding);
  view.querySelector(".skills-rescan").addEventListener("click", () => void refreshSkills(true));
  view.querySelector(".lib-add").addEventListener("click", () => openLibraryAdd(view, state));
  view.querySelector(".lib-sync").addEventListener("click", () => void toggleLibraryPause(view, state));
  view.addEventListener("keydown", (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
      event.preventDefault(); event.stopPropagation(); view.querySelector(".skills-search").focus(); return;
    }
    if (event.key === "Escape" && !view.querySelector(".lib-scrim").hidden) {
      event.stopPropagation(); closeLibraryDialog(view); return;
    }
    if (event.key === "Escape" && state.detailOpen) {
      event.stopPropagation(); state.detailOpen = false; view.querySelector(".lib-detail").classList.remove("is-open"); return;
    }
    const tab = event.target.closest?.(".lib-tab");
    if (tab && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
      let at = LIBRARY_TABS.indexOf(state.tab);
      at = event.key === "Home" ? 0 : event.key === "End" ? LIBRARY_TABS.length - 1 : (at + (event.key === "ArrowRight" ? 1 : -1) + LIBRARY_TABS.length) % LIBRARY_TABS.length;
      event.preventDefault(); event.stopPropagation(); pickLibraryTab(view, state, LIBRARY_TABS[at], true); return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key) || !event.target.closest(".lib-row-open")) return;
    const buttons = [...view.querySelectorAll(`.lib-part[data-part="${state.tab}"] .lib-row:not([hidden]) .lib-row-open`)];
    let at = buttons.indexOf(event.target.closest(".lib-row-open"));
    at = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : at + (event.key === "ArrowDown" ? 1 : -1);
    event.preventDefault(); event.stopPropagation(); buttons[Math.max(0, Math.min(buttons.length - 1, at))]?.focus();
  });
  return state;
}

function localizeSkillsView(view) {
  view.querySelector(".lib-eyebrow").textContent = skillText("library");
  view.querySelector(".lib-title").textContent = skillText("title");
  view.querySelector(".lib-about").textContent = t("library.about", "ZeroCode 안의 모든 에이전트가 이 저장소를 함께 봅니다. 어느 에이전트에서 설치해도 자동으로 여기 들어옵니다.");
  view.querySelector(".skills-rescan").textContent = skillText("reload");
  const add = view.querySelector(".lib-add");
  add.replaceChildren(iconNode("plus"), document.createTextNode(t("library.add", "추가")));
  view.querySelector(".skills-detail-empty").textContent = t("library.pickOne", "왼쪽에서 하나를 고르면 여기에서 보고 고칩니다.");
  const search = view.querySelector(".skills-search");
  search.placeholder = t("library.search", "이름·설명·출처로 찾기");
  search.setAttribute("aria-label", t("library.search", "이름·설명·출처로 찾기"));
  view.querySelector(".lib-filters").setAttribute("aria-label", t("library.filters", "거르기"));
  view.querySelector(".lib-tabs").setAttribute("aria-label", t("library.tabs", "보기"));
}

/* ---- reading -------------------------------------------------------------- */
async function refreshSkills(force = false) {
  if (skillsPending) return skillsPending;
  skillsPending = (async () => {
    try {
      const library = refreshLibrary(force);
      const answer = await invoke(force ? "skills_rescan" : "skills_list", force ? { term: skillsInstallTerm } : {});
      await library;
      if (!answer) return;
      skillsReport = answer; skillsNeedsRescan = false;
      for (const tab of tabs.filter((tab) => tab.kind === "skills")) paintSkillsView(docHost(tab.pane, "skills"));
      paintRequiredSkillBadges();
    } catch (error) {
      for (const view of document.querySelectorAll(".skills-view")) {
        const note = view.querySelector(".skills-error"); note.hidden = false; note.textContent = skillsError(error);
      }
    } finally { skillsPending = null; }
  })();
  return skillsPending;
}

/* The keeper's report. A look is asked for on a forced read: what the person
 * just installed by hand reaches the store before the page draws it. */
async function refreshLibrary(force = false) {
  try {
    libraryReport = await invoke(force ? "library_look" : "library_report");
  } catch (error) {
    libraryReport = libraryReport ?? null;
    for (const view of document.querySelectorAll(".skills-view")) {
      const note = view.querySelector(".skills-error"); note.hidden = false; note.textContent = skillsError(error);
    }
  }
}

function paintRequiredSkillBadges() {
  const missing = (skillsReport?.required ?? []).filter((r) => r.missing_agents.length);
  for (const node of document.querySelectorAll("[data-required-skills]")) {
    node.hidden = missing.length === 0;
    node.textContent = skillText("requiredMissing", { count: missing.length });
    if (!skillsBadgeWired.has(node)) { skillsBadgeWired.add(node); node.addEventListener("click", () => {
      if (node.closest("[data-onboarding-overlay]")) { hideModal(el("onb-scrim")); skillsOnboardingSuspended = true; }
      openSkillsView();
    }); }
  }
}
function paintSkillsStage(tab) {
  const view = docHost(tab.pane, "skills");
  paintSkillsView(view);
  void refreshSkills(skillsNeedsRescan);
}

/* ---- what a row says ---------------------------------------------------------- */
function storeVariant(family) {
  return family.variants.find((variant) => variant.source_id === LIBRARY_STORE_ROOT) ?? null;
}
function librarySkillRecord(name) {
  return libraryReport?.skills?.find((row) => row.name === name) ?? null;
}
/* Which present agents see a skill: the store's, through the store; any
 * other, through the folder it sits in. */
function skillSeenBy(family) {
  const inStore = Boolean(storeVariant(family));
  return libraryAgents().filter((agent) => {
    if (inStore && agent.skills_state === "sees") return true;
    return family.variants.some((variant) => variant.source_id === `home-${agent.id}`
      || (variant.roots ?? []).some((root) => root.owner === agent.id));
  });
}
function skillOrigin(family) {
  const record = librarySkillRecord(family.name);
  if (family.bundled_name) return t("library.origin.bundle", "ZeroCode 동봉");
  if (record?.origin && !["store", "person"].includes(record.origin)) {
    return t("library.origin.from", "{{who}}에서 설치", { who: libraryWho(record.origin) });
  }
  if (record?.origin === "person") return t("library.origin.person", "직접 추가");
  if (storeVariant(family)) return t("library.origin.store", "공통 저장소");
  const variant = family.variants[0];
  if (variant?.source_kind === "plugin") return t("library.origin.plugin", "플러그인");
  if (variant?.source_kind === "repo") return t("library.origin.repo", "이 프로젝트");
  return variant?.source_label ?? "";
}
/* The status a row ends with: a dot and its words, never the dot alone. */
function skillStatus(family) {
  const record = librarySkillRecord(family.name);
  if (record?.pick?.length) return { tone: "you", text: t("library.status.pick", "고르기 필요") };
  const seen = skillSeenBy(family).length;
  const total = libraryAgents().length;
  if (!storeVariant(family)) {
    const variant = family.variants[0];
    if (variant?.source_kind === "plugin") return { tone: "own", text: t("library.status.plugin", "플러그인에서 관리") };
    if (variant?.source_kind === "repo") return { tone: "own", text: t("library.status.repo", "이 프로젝트만") };
    return { tone: "own", text: t("library.status.only", "에이전트 {{count}}곳만", { count: seen }) };
  }
  if (total > 0 && seen >= total) return { tone: "ok", text: t("library.status.all", "모든 에이전트") };
  return { tone: "part", text: t("library.status.some", "에이전트 {{seen}}/{{total}}", { seen, total }) };
}
function serverStatus(server) {
  if (server.pick?.length) return { tone: "you", text: t("library.status.pick", "고르기 필요") };
  if (server.own && !server.shared) return { tone: "own", text: t("library.status.own", "{{who}} 전용", { who: libraryOwners(server) }) };
  if (server.disabled) return { tone: "off", text: t("library.status.off", "꺼짐") };
  const counted = server.agents.filter((agent) => !["elsewhere", "unsupported", "unreadable"].includes(agent.state));
  const has = counted.filter((agent) => agent.state === "has").length;
  if (counted.length > 0 && has >= counted.length) return { tone: "ok", text: t("library.status.all", "모든 에이전트") };
  return { tone: "part", text: t("library.status.some", "에이전트 {{seen}}/{{total}}", { seen: has, total: counted.length }) };
}
function libraryKindWord(kind) {
  if (kind === "http") return t("library.kind.http", "원격 HTTP");
  if (kind === "sse") return t("library.kind.sse", "원격 SSE");
  return t("library.kind.stdio", "로컬 실행");
}
function statusNode(status) {
  const node = skillElement("span", `lib-status is-${status.tone}`);
  node.append(skillElement("span", "lib-status-dot"));
  node.append(document.createTextNode(status.text));
  return node;
}

/* ---- painting -------------------------------------------------------------- */
function paintSkillsView(view) {
  const state = wireSkillsView(view);
  if (state.language !== locale) {
    state.language = locale; localizeSkillsView(view);
  }
  const resume = view.querySelector(".skills-onboarding-return"); resume.hidden = !skillsOnboardingSuspended; resume.textContent = skillText("resumeOnboarding");
  paintLibraryHead(view, state);
  paintLibraryAgents(view);
  paintLibraryTabs(view, state);
  paintLibraryAttention(view, state);
  paintLibraryRequired(view);
  paintLibraryFilters(view, state);
  paintLibraryList(view, state);
  paintLibraryFirstCall(view, state);
  // A server's detail is cheap and follows every report; a skill's reads its
  // file, so it is read again only when another skill is picked.
  if (state.tab === "mcp" || state.painted !== `${state.tab}:${state.selected[state.tab] ?? ""}`) void paintLibraryDetail(view, state);
  view.querySelector(".lib-tools").hidden = state.tab === "log";
  const report = skillsReport;
  const note = view.querySelector(".skills-error");
  if (report?.capped) { note.hidden = false; note.textContent = skillText("capped"); }
  const latestPlan = report?.plans?.at(-1);
  const planStatus = view.querySelector(".skills-plan-status"); planStatus.hidden = !latestPlan;
  planStatus.textContent = latestPlan ? (latestPlan.error || skillText(`plan_${latestPlan.status}`)) : "";
  if (latestPlan) planStatus.dataset.tip = latestPlan.command;
}

function paintLibraryHead(view) {
  const sync = view.querySelector(".lib-sync");
  const paused = Boolean(libraryReport?.paused);
  const running = Boolean(libraryReport?.running);
  sync.classList.toggle("is-paused", paused);
  sync.classList.toggle("is-running", running && !paused);
  sync.setAttribute("aria-pressed", String(!paused));
  const words = paused
    ? t("library.sync.paused", "자동 공통화 멈춤")
    : running ? t("library.sync.running", "맞추는 중…") : t("library.sync.on", "자동 공통화 켜짐");
  sync.querySelector(".lib-sync-text").textContent = words;
  labelButton(sync, paused
    ? t("library.sync.resumeTip", "눌러서 다시 켭니다. 켜면 어느 에이전트에서 설치해도 공통 저장소로 들어옵니다.")
    : t("library.sync.pauseTip", "눌러서 멈춥니다. 멈추면 에이전트마다 따로 둡니다."));
}

function paintLibraryAgents(view) {
  const host = view.querySelector(".lib-agents");
  const agents = libraryAgents();
  if (!agents.length) { host.replaceChildren(); return; }
  const label = skillElement("span", "lib-agents-label", t("library.agents", "이 저장소를 보는 에이전트 {{count}}", { count: agents.length }));
  host.replaceChildren(label, ...agents.map((agent) => {
    const chip = skillElement("span", `lib-chip is-${agent.skills_state}`);
    chip.append(agentIcon({ id: agent.id, name: agent.label, favicon_domain: agent.favicon_domain }));
    chip.append(skillElement("span", "lib-chip-name", agent.label));
    const how = libraryAgentHow(agent);
    chip.dataset.tip = `${agent.label} · ${how}`;
    chip.setAttribute("aria-label", `${agent.label}: ${how}`);
    return chip;
  }));
}
function libraryAgentHow(agent) {
  switch (agent.skills_state) {
    case "machine-login": return t("library.how.machineLogin", "이 Mac의 Claude 로그인으로 실행 중입니다 — 거기서 설치한 스킬·MCP는 공통 저장소로 들어오지만, 공통 저장소의 것을 그 설정에 쓰지는 않습니다");
    case "not-linked": return t("library.how.notLinked", "스킬 저장소에 아직 잇지 못했습니다");
    case "own-only": return t("library.how.ownOnly", "자기 스킬 폴더만 읽습니다 — 저장소의 스킬이 그 폴더로 들어가지 않습니다(MCP는 공통)");
    default: break;
  }
  if (agent.skills === "window-home") return t("library.how.windowHome", "창 전용 홈의 스킬 폴더가 공통 저장소입니다");
  if (agent.skills === "window-env") return t("library.how.windowEnv", "ZeroCode 터미널에서 공통 저장소를 읽습니다");
  return t("library.how.native", "공용 폴더(~/.agents/skills)를 바로 읽습니다");
}

function paintLibraryTabs(view, state) {
  const host = view.querySelector(".lib-tabs");
  const counts = {
    skills: skillsReport?.families?.length ?? 0,
    mcp: libraryReport?.servers?.length ?? 0,
    log: libraryReport?.log?.length ?? 0,
  };
  const asked = libraryAttention().length;
  host.replaceChildren(...LIBRARY_TABS.map((id) => {
    const button = skillElement("button", "lib-tab");
    button.type = "button";
    button.setAttribute("role", "tab");
    button.id = `lib-tab-${id}`;
    button.setAttribute("aria-selected", String(state.tab === id));
    button.tabIndex = state.tab === id ? 0 : -1;
    const word = id === "skills" ? t("library.tab.skills", "스킬") : id === "mcp" ? t("library.tab.mcp", "MCP 서버") : t("library.tab.log", "최근 변경");
    button.append(document.createTextNode(word), skillElement("span", "lib-tab-count", String(counts[id])));
    if (id === "mcp" && asked) button.append(skillElement("span", "lib-tab-ask", t("library.tab.ask", "확인 {{count}}", { count: asked })));
    button.addEventListener("click", () => pickLibraryTab(view, state, id, false));
    return button;
  }));
}
function pickLibraryTab(view, state, id, focus) {
  state.tab = id; state.detailOpen = false; state.painted = null;
  view.querySelector(".lib-detail").classList.remove("is-open");
  paintSkillsView(view);
  if (focus) view.querySelector(`#lib-tab-${id}`)?.focus();
}

/* What waits for the person: a version to choose, a list that could not be
 * read. Said on the MCP tab, counted on its tab label. */
function libraryAttention() {
  const out = [];
  for (const server of libraryReport?.servers ?? []) if (server.pick?.length) out.push({ kind: "pick", server });
  for (const agent of libraryAgents()) if (agent.mcp_state === "unreadable") out.push({ kind: "unreadable", agent });
  return out;
}
function paintLibraryAttention(view, state) {
  const host = view.querySelector(".lib-attention");
  const items = [];
  if (state.tab === "mcp") {
    for (const item of libraryAttention()) {
      const line = skillElement("li", "lib-attention-line");
      if (item.kind === "pick") {
        line.append(skillElement("strong", "", item.server.name), document.createTextNode(` — ${t("library.attention.pick", "에이전트마다 내용이 달랐습니다.")} `));
        line.append(libraryButton(t("library.attention.choose", "하나 고르기"), () => selectLibraryServer(view, state, item.server.name), "lib-link"));
      } else {
        line.append(skillElement("strong", "", item.agent.label), document.createTextNode(` — ${t("library.attention.unreadable", "MCP 설정 파일을 읽을 수 없어 건드리지 않습니다.")}`));
        line.dataset.tip = item.agent.mcp_file;
      }
      items.push(line);
    }
  }
  if (state.tab === "skills") {
    for (const record of libraryReport?.skills ?? []) {
      if (!record.pick?.length) continue;
      const line = skillElement("li", "lib-attention-line");
      line.append(skillElement("strong", "", record.name), document.createTextNode(` — ${t("library.attention.skillPick", "같은 이름의 다른 내용이 있습니다.")} `));
      const family = skillsReport?.families?.find((one) => one.name === record.name);
      if (family) line.append(libraryButton(t("library.attention.choose", "하나 고르기"), () => void selectSkillFamily(view, family.id), "lib-link"));
      items.push(line);
    }
  }
  if (!items.length) { host.replaceChildren(); host.hidden = true; return; }
  host.hidden = false;
  const box = skillElement("div", "lib-note is-you");
  box.setAttribute("role", "note");
  box.append(iconNode("alert"));
  const list = skillElement("ul", "lib-attention-list"); list.append(...items);
  box.append(list);
  host.replaceChildren(box);
}

/* The skills a fresh agent still lacks and the shipped copies an earlier
 * release left: both the person's to press, so both stand above the list
 * while there is anything to say, and not otherwise. */
function paintLibraryRequired(view) {
  const report = skillsReport;
  const required = view.querySelector(".skills-required");
  const bundledHost = view.querySelector(".skills-bundled");
  required.replaceChildren(); bundledHost.replaceChildren();
  if (!report) { required.hidden = true; bundledHost.hidden = true; return; }
  const missing = (report.required ?? []).filter((r) => r.missing_agents.length);
  if (missing.length) {
    required.append(skillElement("strong", "", skillText("requiredMissing", { count: missing.length })));
    required.append(skillElement("span", "lib-quiet", skillText("nativeNotice")));
    for (const item of missing) {
      const button = skillButton("bundledItem", () => void installRequiredSkill(view, item.name), "btn btn--sm", { name: item.name });
      button.dataset.tip = skillText("requiredItem", { name: item.name, agents: item.missing_agents.join(", ") });
      required.append(button);
    }
  }
  required.hidden = !missing.length;
  const stale = (report.bundled ?? []).filter((item) => item.copies.some((copy) => copy.state === "stale" || copy.state === "missing"));
  for (const item of stale) bundledHost.append(bundledSkillLine(view, item));
  bundledHost.hidden = !stale.length;
}
/* One line per shipped skill with a copy to write. 「고쳐 쓰기」 stands only
 * where a copy is missing or an earlier release, and the backend writes only
 * those: a copy edited by hand is named and never offered (t-55424). The
 * keeper's seed brings an earlier release's copy nobody touched up to date by
 * itself (t-164361), so the press is left for a place the person emptied or a
 * copy that holds a file of theirs. */
const BUNDLED_COPY_WORDS = Object.freeze({ current: "copyCurrent", stale: "copyStale", edited: "copyEdited", missing: "copyMissing" });
function bundledSkillLine(view, item) {
  const line = skillElement("p", "skills-bundled-line");
  line.dataset.skill = item.name;
  const counts = ["stale", "edited", "missing"]
    .map((state) => [state, item.copies.filter((copy) => copy.state === state).length])
    .filter(([, count]) => count);
  const said = counts.length
    ? counts.map(([state, count]) => skillText("copyCount", { state: skillText(BUNDLED_COPY_WORDS[state]), count })).join(" · ")
    : skillText("copyCurrent");
  line.append(skillElement("strong", "", item.name), skillElement("span", "skills-bundled-state", said));
  line.dataset.tip = item.copies.map((copy) => `${copy.path} · ${skillText(BUNDLED_COPY_WORDS[copy.state] ?? "copyEdited")}`).join("\n");
  if (item.copies.some((copy) => copy.state === "stale" || copy.state === "missing")) {
    const button = skillButton("rewrite", () => void installRequiredSkill(view, item.name), "btn btn--sm");
    button.dataset.tip = skillText("rewriteTip");
    line.append(button);
  }
  return line;
}

/* The three filters are made once and dressed after, so picking one makes no
 * node — the same promise the rows keep. */
function paintLibraryFilters(view, state) {
  const host = view.querySelector(".lib-filters");
  if (host.childElementCount !== LIBRARY_FILTERS.length) {
    host.replaceChildren(...LIBRARY_FILTERS.map((id) => {
      const button = skillElement("button", "lib-seg");
      button.type = "button";
      button.dataset.filter = id;
      button.addEventListener("click", () => { state.filter = id; paintLibraryFilters(view, state); filterLibraryList(view, state); });
      return button;
    }));
  }
  for (const button of host.children) {
    const id = button.dataset.filter;
    const word = id === "all" ? t("library.filter.all", "전체") : id === "attention" ? t("library.filter.attention", "확인 필요") : t("library.filter.own", "에이전트 전용");
    if (button.textContent !== word) button.textContent = word;
    button.setAttribute("aria-pressed", String(state.filter === id));
  }
}


/* A row is made once per item and dressed in place after: a new report
 * changes words, a search or a filter only hides rows — no node is made, so
 * three hundred skills filter as fast as three. */
function makeLibraryRow(view, state, tab, key) {
  const node = skillElement("div", "lib-row");
  node.setAttribute("role", "listitem");
  node.dataset.key = key;
  const open = skillElement("button", "lib-row-open");
  open.type = "button";
  const main = skillElement("span", "lib-row-main");
  const head = skillElement("span", "lib-row-title");
  const name = skillElement("strong", "");
  const badges = skillElement("span", "lib-row-badges");
  head.append(name, badges);
  const line = skillElement("span", "lib-row-line");
  main.append(head, line);
  const origin = skillElement("span", "lib-row-origin");
  const status = skillElement("span", "lib-status");
  const words = document.createTextNode("");
  status.append(skillElement("span", "lib-status-dot"), words);
  open.append(main, origin, status);
  open.addEventListener("click", () => {
    if (tab === "mcp") selectLibraryServer(view, state, node.dataset.key);
    else void selectSkillFamily(view, node.dataset.key);
  });
  node.append(open);
  let toggle = null;
  if (tab === "mcp") {
    toggle = skillElement("button", "lib-switch");
    toggle.type = "button";
    toggle.setAttribute("role", "switch");
    toggle.addEventListener("click", () => {
      const server = libraryReport?.servers?.find((one) => one.name === node.dataset.key);
      if (server) void libraryAct(view, state, "library_server_switch", { name: server.name, on: Boolean(server.disabled) });
    });
    node.append(toggle);
  }
  return { node, open, name, badges, badgeWords: "", line, origin, status, words, toggle, search: "", tone: "" };
}
function dressLibraryRow(entry, { title, badges, line, mono, origin, status, search, toggle }) {
  if (entry.name.textContent !== title) entry.name.textContent = title;
  const badgeWords = badges.join("\u0000");
  if (entry.badgeWords !== badgeWords) {
    entry.badgeWords = badgeWords;
    entry.badges.replaceChildren(...badges.map((badge) => skillElement("span", "lib-badge", badge)));
  }
  if (entry.line.textContent !== line) entry.line.textContent = line;
  entry.line.hidden = !line;
  entry.line.classList.toggle("is-mono", Boolean(mono));
  if (entry.origin.textContent !== origin) entry.origin.textContent = origin;
  entry.status.className = `lib-status is-${status.tone}`;
  if (entry.words.data !== status.text) entry.words.data = status.text;
  entry.tone = status.tone;
  entry.search = search;
  if (entry.toggle) {
    entry.toggle.hidden = !toggle;
    if (toggle) {
      entry.toggle.setAttribute("aria-checked", String(toggle.on));
      entry.toggle.setAttribute("aria-label", toggle.label);
      entry.toggle.dataset.tip = toggle.label;
    }
  }
}
/* Bring one tab's rows in step with its report: new items get a row, gone
 * ones lose theirs, the rest are dressed where they stand. */
function syncLibraryRows(view, state, tab, items) {
  const part = view.querySelector(`.lib-part[data-part="${tab}"]`);
  const rows = state.rows[tab];
  const keep = new Set(items.map((item) => item.key));
  for (const [key, entry] of rows) if (!keep.has(key)) { entry.node.remove(); rows.delete(key); }
  let previous = null;
  for (const item of items) {
    let entry = rows.get(item.key);
    if (!entry) { entry = makeLibraryRow(view, state, tab, item.key); rows.set(item.key, entry); }
    dressLibraryRow(entry, item);
    const next = previous ? previous.nextSibling : part.firstChild;
    if (next !== entry.node) part.insertBefore(entry.node, next);
    previous = entry.node;
  }
}
/* What ZeroCode installs by default stands at the top of its list, the rest
 * after it, each in the report's own order (2026-11-08: 「실제로 기본으로
 * 설치되는 mcp나 스킬은 위쪽에」 — the bundled skills stood scattered among a
 * hundred and more by name). */
function defaultsFirst(items, isDefault) {
  return [...items.filter(isDefault), ...items.filter((item) => !isDefault(item))];
}
function libraryServerItems() {
  return defaultsFirst(libraryReport?.servers ?? [], (server) => server.origin === "bundle").map((server) => ({
    key: server.name, title: server.name, badges: [libraryKindWord(server.kind)], line: server.summary, mono: true,
    origin: server.origin ? libraryWho(server.origin) : "", status: serverStatus(server),
    search: [server.name, server.summary, server.origin ? libraryWho(server.origin) : "", libraryKindWord(server.kind)].join(" ").toLowerCase(),
    toggle: server.in_store ? { on: !server.disabled, label: t("library.mcp.switchTip", "{{name}}: 모든 에이전트에서 켜기·끄기", { name: server.name }) } : null,
  }));
}
function librarySkillItems() {
  return defaultsFirst(skillsReport?.families ?? [], (family) => Boolean(family.bundled_name)).map((family) => {
    const variant = family.variants.find((v) => v.description) ?? family.variants[0];
    const usage = family.usage?.count_7d ? t("library.usage", "7일 {{count}}회", { count: family.usage.count_7d }) : "";
    const badges = [];
    if (family.bundled_name) badges.push(t("library.badge.bundle", "동봉"));
    if (family.conflict) badges.push(skillText("conflict"));
    const origin = skillOrigin(family);
    return {
      key: family.id, title: family.name, badges, line: variant?.description ?? "", mono: false,
      origin: [origin, usage].filter(Boolean).join(" · "), status: skillStatus(family), toggle: null,
      search: [family.name, origin, ...family.variants.flatMap((v) => [v.description ?? "", v.source_label])].join(" ").toLowerCase(),
    };
  });
}

function paintLibraryList(view, state) {
  for (const part of view.querySelectorAll(".lib-part")) part.hidden = part.dataset.part !== state.tab;
  if (state.tab === "log") {
    const part = view.querySelector('.lib-part[data-part="log"]');
    part.setAttribute("aria-label", t("library.tab.log", "최근 변경"));
    part.replaceChildren(...(libraryReport?.log ?? []).map((row) => libraryLogRow(view, state, row)));
  } else if (state.tab === "mcp") {
    view.querySelector('.lib-part[data-part="mcp"]').setAttribute("aria-label", t("library.tab.mcp", "MCP 서버"));
    syncLibraryRows(view, state, "mcp", libraryServerItems());
  } else {
    view.querySelector('.lib-part[data-part="skills"]').setAttribute("aria-label", t("library.tab.skills", "스킬"));
    syncLibraryRows(view, state, "skills", librarySkillItems());
  }
  filterLibraryList(view, state);
}

/* 「MCP 서버를 부를 때만 띄우기」 (t-110740). On, a Claude pane the window opens
 * starts a local server at the first call to one of its tools; off, every pane
 * starts every server with its session, as before. One row over the server
 * rows, on the MCP tab alone. A window that cannot (Windows, a development
 * build with no helper beside it) keeps the row with its switch unpressable
 * and says why; a report from before the two fields reads as on and not ready.
 * Made anew on every paint, so the switch never answers with an old state; a
 * switch that held the focus hands it to the new one. */
function paintLibraryFirstCall(view, state) {
  const host = view.querySelector(".lib-first-call");
  if (state.tab !== "mcp" || !libraryReport) { host.hidden = true; host.replaceChildren(); return; }
  const on = libraryReport.mcp_on_first_call !== false;
  const ready = libraryReport.mcp_on_first_call_ready === true;
  const label = t("library.mcp.firstCall.label", "MCP 서버를 부를 때만 띄우기");
  const words = skillElement("span", "lib-row-main");
  words.append(skillElement("span", "lib-first-call-label", label),
    skillElement("span", "lib-quiet", t("library.mcp.firstCall.about", "Claude 판이 MCP 서버를 처음 부를 때 띄웁니다. 끄면 판마다 모든 서버를 바로 띄웁니다.")));
  if (!ready) words.append(skillElement("span", "lib-quiet", t("library.mcp.firstCall.notReady", "이 창에서는 쓸 수 없습니다(Windows · 개발 빌드).")));
  const focused = host.contains(document.activeElement);
  const toggle = librarySwitch(on, label, (next) => void libraryAct(view, state, "library_mcp_on_first_call", { on: next }), !ready);
  host.replaceChildren(words, toggle);
  host.hidden = false;
  if (focused) toggle.focus();
}

/* The search and the filter: rows are shown or hidden, never made. */
function filterLibraryList(view, state) {
  const total = view.querySelector(".skills-total");
  const empty = view.querySelector(".lib-empty");
  if (state.tab === "log") {
    total.textContent = "";
    empty.hidden = (libraryReport?.log ?? []).length > 0;
    empty.textContent = t("library.log.empty", "아직 바뀐 것이 없습니다.");
    return;
  }
  const rows = state.rows[state.tab];
  let shown = 0;
  for (const entry of rows.values()) {
    const matches = (state.filter === "all"
      || (state.filter === "attention" && entry.tone === "you")
      || (state.filter === "own" && entry.tone === "own"))
      && (!state.query || entry.search.includes(state.query));
    entry.node.hidden = !matches;
    entry.node.setAttribute("aria-current", String(state.selected[state.tab] === entry.node.dataset.key));
    if (matches) shown++;
  }
  total.textContent = skillText("filtered", { shown, count: rows.size });
  empty.hidden = shown > 0;
  if (state.tab === "mcp") {
    empty.textContent = rows.size ? skillText("noneMatch") : t("library.mcp.none", "공통 저장소에 MCP 서버가 없습니다. 「추가」로 넣거나, 아무 에이전트에서 추가하면 여기에 들어옵니다.");
  } else {
    empty.textContent = !skillsReport ? skillText("loading") : rows.size ? skillText("noneMatch") : skillText("none");
  }
}

/* ---- 최근 변경 ---------------------------------------------------------------- */
function libraryLogWords(row) {
  const vars = { who: libraryWho(row.who), name: row.name, skills: row.count_skills, servers: row.count_servers, asked: row.count_asked };
  const skill = row.item === "skill";
  switch (row.kind) {
    case "taken-in": return skill ? t("library.log.takenInSkill", "{{who}}가 스킬 {{name}}을(를) 설치 → 공통 저장소로", vars) : t("library.log.takenInMcp", "{{who}}가 MCP {{name}}을(를) 추가 → 공통 저장소 → 모든 에이전트", vars);
    case "edited": return t("library.log.edited", "{{who}}에서 {{name}}을(를) 고침 → 모든 에이전트에 반영", vars);
    case "removed": return row.who === "store" ? t("library.log.removedStore", "공통 저장소에서 {{name}}이(가) 빠짐", vars) : t("library.log.removed", "{{who}}에서 {{name}}을(를) 지움 → 모든 에이전트에서 뺌", vars);
    case "asked": return t("library.log.asked", "{{name}}: 에이전트마다 내용이 달라 고르기를 기다립니다", vars);
    case "added": return t("library.log.added", "직접 추가: {{name}}", vars);
    case "deleted": return t("library.log.deleted", "직접 삭제: {{name}}", vars);
    case "switched-off": return t("library.log.switchedOff", "{{name}} 끔 · 모든 에이전트", vars);
    case "switched-on": return t("library.log.switchedOn", "{{name}} 켬 · 모든 에이전트", vars);
    case "agent-off": return t("library.log.agentOff", "{{who}}에서 {{name}} 끔", vars);
    case "agent-on": return t("library.log.agentOn", "{{who}}에서 {{name}} 켬", vars);
    case "chosen": return t("library.log.chosen", "{{name}}: 고른 내용으로 맞춤", vars);
    case "aligned": return t("library.log.aligned", "{{who}}의 {{name}} 사본을 보관하고 뺌 → 공통 저장소의 것을 씀", vars);
    case "shared": return t("library.log.shared", "{{who}} 전용이던 {{name}}을(를) 모두에게 공유", vars);
    case "linked": return t("library.log.linked", "창의 Claude Code가 공통 스킬 저장소를 읽게 연결", vars);
    case "first-merge": return t("library.log.firstMerge", "처음 합침: 스킬 {{skills}}개 · MCP 서버 {{servers}}개를 공통 저장소로 · 고르기 필요 {{asked}}", vars);
    case "reset": return t("library.log.reset", "{{who}}의 MCP 목록이 한꺼번에 비어 공통 저장소의 서버를 다시 넣음 — 일부러 지웠다면 여기서 지우세요", vars);
    case "failed": return t("library.log.failed", "{{who}}에 {{name}} 반영 못 함 — 다음 확인 때 다시 합니다", vars);
    case "undone": return t("library.log.undone", "되돌림: {{name}}", vars);
    default: return `${row.kind} ${row.name}`;
  }
}
function libraryLogRow(view, state, row) {
  const line = skillElement("div", "lib-log-row");
  line.setAttribute("role", "listitem");
  const when = skillElement("time", "lib-log-time", agoWord(row.at_ms, Date.now()));
  when.dateTime = new Date(row.at_ms).toISOString();
  when.dataset.tip = new Date(row.at_ms).toLocaleString();
  const agent = libraryReport?.agents?.find((one) => one.id === row.who);
  const face = agent ? agentIcon({ id: agent.id, name: agent.label, favicon_domain: agent.favicon_domain }) : skillElement("span", "lib-log-face");
  if (!agent) face.append(iconNode(row.who === "person" ? "pencil" : "sparkles"));
  const words = skillElement("span", "lib-log-words");
  words.append(skillElement("span", "lib-log-what", libraryLogWords(row)));
  if (row.detail) words.append(skillElement("span", "lib-log-detail", skillsError(row.detail)));
  line.append(when, face, words);
  if (row.undo) line.append(libraryButton(t("library.undo", "되돌리기"), () => void libraryAct(view, state, "library_undo", { id: row.id }), "btn btn--sm", "undo-2"));
  return line;
}

/* ---- the detail ---------------------------------------------------------------- */
async function paintLibraryDetail(view, state) {
  const host = view.querySelector(".skills-detail-content");
  const blank = view.querySelector(".skills-detail-empty");
  state.painted = `${state.tab}:${state.selected[state.tab] ?? ""}`;
  if (state.tab === "log") {
    blank.hidden = true; host.hidden = false;
    host.replaceChildren(skillElement("p", "lib-eyebrow", t("library.tab.log", "최근 변경")),
      skillElement("h2", "", t("library.log.title", "자동으로 한 일")),
      skillElement("p", "lib-quiet", t("library.log.help", "에이전트가 설치·추가·삭제한 것과 ZeroCode가 저장소에 맞춘 것이 모두 남습니다. 지운 스킬은 휴지통에서, 바꾼 설정은 백업에서 되살립니다.")));
    return;
  }
  const key = state.selected[state.tab];
  if (state.tab === "mcp") {
    const server = libraryReport?.servers?.find((one) => one.name === key);
    if (!server) { host.hidden = true; host.replaceChildren(); blank.hidden = false; return; }
    paintServerDetail(view, state, server);
    return;
  }
  const family = skillsReport?.families?.find((one) => one.id === key);
  if (!family) { host.hidden = true; host.replaceChildren(); blank.hidden = false; return; }
  await selectSkillFamily(view, family.id);
}

function libraryDetailBack(view, state) {
  const back = libraryButton(t("library.back", "목록"), () => {
    state.detailOpen = false; view.querySelector(".lib-detail").classList.remove("is-open");
    view.querySelector(`.lib-row[aria-current="true"] .lib-row-open`)?.focus();
  }, "btn btn--ghost btn--sm lib-back", "arrow-left");
  return back;
}
function openLibraryDetail(view, state) {
  state.detailOpen = true;
  view.querySelector(".lib-detail").classList.add("is-open");
}

function selectLibraryServer(view, state, name) {
  state.tab = "mcp"; state.selected.mcp = name; state.filter = state.filter === "own" ? "all" : state.filter;
  paintSkillsView(view);
  const server = libraryReport?.servers?.find((one) => one.name === name);
  if (server) paintServerDetail(view, state, server);
  openLibraryDetail(view, state);
}

function libraryFacts(rows) {
  const facts = skillElement("dl", "lib-facts");
  for (const [term, value, mono] of rows) {
    if (!value) continue;
    facts.append(skillElement("dt", "", term));
    const dd = skillElement("dd", mono ? "is-mono" : "");
    if (value instanceof Node) dd.append(value); else dd.textContent = value;
    facts.append(dd);
  }
  return facts;
}

function paintServerDetail(view, state, server) {
  const host = view.querySelector(".skills-detail-content");
  view.querySelector(".skills-detail-empty").hidden = true; host.hidden = false;
  state.painted = `mcp:${server.name}`;
  const parts = [libraryDetailBack(view, state), skillElement("p", "lib-eyebrow", t("library.mcp.eyebrow", "MCP 서버")), skillElement("h2", "lib-detail-name", server.name)];
  parts.push(skillElement("p", "lib-path", `${libraryReport?.store_mcp ?? "~/.agents/mcp.json"} · ${server.name}`));
  if (server.pick?.length) parts.push(...libraryPickBlock(view, state, server));
  if (server.own && !server.shared) {
    const note = skillElement("div", "lib-note is-you");
    note.append(skillElement("strong", "", t("library.own.title", "{{who}} 전용", { who: libraryOwners(server) })));
    const why = server.kept_with?.length
      ? t("library.own.keptBody", "「최근 변경」에서 가져옴을 되돌려 위 에이전트에만 남겨 둔 서버라 다른 에이전트와 나누지 않습니다.")
      : t("library.own.body", "그 에이전트가 자기 기능으로 넣은 서버라 다른 에이전트와 나누지 않습니다.");
    note.append(document.createTextNode(` — ${why} `));
    note.append(libraryButton(t("library.own.share", "모두에게 공유"), () => void libraryAct(view, state, "library_server_share", { name: server.name }), "btn btn--sm"));
    parts.push(note);
  }
  const actions = skillElement("div", "lib-actions");
  const check = libraryButton(t("library.mcp.check", "연결 확인"), async () => {
    check.disabled = true; check.replaceChildren(iconNode("loader"), document.createTextNode(t("library.mcp.checking", "확인 중…")));
    try {
      const answer = await invoke("library_server_check", { name: server.name });
      const words = answer.state === "connected" ? t("library.mcp.connected", "연결됨") : answer.state === "failed" ? t("library.mcp.failed", "연결 안 됨") : t("library.mcp.unknown", "확인할 수 없음(창의 Claude Code가 필요)");
      result.textContent = answer.detail ? `${words} · ${answer.detail}` : words;
      result.className = `lib-check is-${answer.state}`;
    } catch (error) { result.textContent = skillsError(error); }
    finally { check.disabled = false; check.replaceChildren(iconNode("activity"), document.createTextNode(t("library.mcp.check", "연결 확인"))); }
  }, "btn btn--sm", "activity");
  check.disabled = server.disabled || !server.in_store;
  const result = skillElement("p", "lib-check", "");
  actions.append(check);
  if (server.in_store) actions.append(libraryButton(t("library.mcp.edit", "고치기"), () => openLibraryAdd(view, state, { server }), "btn btn--sm", "pencil"));
  if (server.in_store) actions.append(libraryButton(t("library.delete", "삭제…"), () => confirmLibraryDelete(view, state, { server }), "btn btn--sm btn--halt", "trash"));
  parts.push(actions, result);
  const secretsWord = server.kind === "stdio" ? t("library.mcp.env", "환경 변수") : t("library.mcp.headers", "헤더");
  const secrets = server.secrets?.length ? skillElement("span", "lib-secrets") : null;
  if (secrets) for (const name of server.secrets) { const item = skillElement("span", "lib-secret"); item.append(skillElement("span", "", name), skillElement("span", "lib-secret-mask", "••••••")); secrets.append(item); }
  parts.push(libraryFacts([
    [t("library.mcp.kind", "실행"), libraryKindWord(server.kind)],
    [server.kind === "stdio" ? t("library.mcp.command", "명령") : t("library.mcp.address", "주소"), server.summary, true],
    [secretsWord, secrets],
    [t("library.mcp.origin", "출처"), server.origin ? `${libraryWho(server.origin)}${server.at_ms ? ` · ${agoWord(server.at_ms, Date.now())}` : ""}` : ""],
  ]));
  const agents = server.agents ?? [];
  const head = skillElement("h3", "lib-section");
  head.append(document.createTextNode(t("library.mcp.agents", "에이전트별")), skillElement("span", "lib-quiet", `${agents.filter((a) => a.state === "has").length}/${agents.length}`));
  parts.push(head);
  const list = skillElement("ul", "lib-agent-list");
  for (const row of agents) {
    const agent = libraryReport?.agents?.find((one) => one.id === row.id);
    if (!agent) continue;
    const item = skillElement("li", "lib-agent-row");
    item.append(agentIcon({ id: agent.id, name: agent.label, favicon_domain: agent.favicon_domain }), skillElement("span", "lib-agent-name", agent.label));
    item.append(statusNode(libraryAgentState(row.state)));
    const tail = skillElement("span", "lib-agent-tail");
    if (server.kind !== "stdio" && agent.login && row.state === "has") {
      // A sign-in is the person's: an agent pressing in the window is refused here and by the backend.
      const login = libraryButton(t("library.mcp.login", "로그인"), () => void libraryLogin(server.name, agent.id), "btn btn--sm");
      login.dataset.personOnly = "";
      tail.append(login);
    }
    if (!["elsewhere", "unsupported", "unreadable"].includes(row.state)) {
      const on = !(server.off ?? []).includes(agent.id);
      tail.append(librarySwitch(on, t("library.mcp.agentTip", "{{agent}}에서 {{name}}", { agent: agent.label, name: server.name }), (next) => void libraryAct(view, state, "library_server_agent", { name: server.name, agent: agent.id, on: next }), server.disabled || !server.in_store));
    }
    item.append(tail);
    list.append(item);
  }
  parts.push(list, skillElement("p", "lib-quiet", t("library.mcp.loginNote", "로그인은 에이전트마다 따로입니다. 토큰을 에이전트끼리 복사하지 않습니다. 이미 열린 세션은 다시 열면 바뀐 목록을 봅니다.")));
  host.replaceChildren(...parts);
}
function libraryAgentState(state) {
  switch (state) {
    case "has": return { tone: "ok", text: t("library.agent.has", "봄") };
    case "missing": return { tone: "part", text: t("library.agent.missing", "맞추는 중") };
    case "off": return { tone: "off", text: t("library.agent.off", "끔") };
    case "elsewhere": return { tone: "own", text: t("library.agent.elsewhere", "나누지 않음") };
    case "differs": return { tone: "you", text: t("library.agent.differs", "다른 내용") };
    case "unreadable": return { tone: "you", text: t("library.agent.unreadable", "설정을 못 읽음") };
    case "unsupported": return { tone: "off", text: t("library.agent.unsupported", "이 방식은 못 받음") };
    default: return { tone: "part", text: state };
  }
}
function libraryPickBlock(view, state, server) {
  const note = skillElement("div", "lib-note is-you");
  note.append(skillElement("strong", "", t("library.pick.title", "하나 고르기")), document.createTextNode(` — ${t("library.pick.body", "같은 이름이 에이전트마다 다르게 적혀 있었습니다. 고르면 모든 에이전트가 그것을 씁니다.")}`));
  const group = skillElement("div", "lib-pick");
  group.setAttribute("role", "radiogroup");
  group.setAttribute("aria-label", t("library.pick.title", "하나 고르기"));
  server.pick.forEach((candidate, index) => {
    const label = skillElement("label", "lib-pick-option");
    const input = document.createElement("input");
    input.type = "radio"; input.name = `lib-pick-${server.name}`; input.value = candidate.fingerprint; input.checked = index === 0;
    const words = skillElement("span", "lib-pick-words");
    words.append(skillElement("strong", "is-mono", candidate.summary), skillElement("span", "lib-quiet", `${candidate.remote ? t("library.kind.remote", "원격") : t("library.kind.stdio", "로컬 실행")} · ${candidate.agents.map(libraryWho).join(", ")}`));
    label.append(input, words);
    group.append(label);
  });
  const choose = libraryButton(t("library.pick.apply", "이것으로 맞추기"), () => {
    const picked = group.querySelector("input:checked")?.value;
    if (picked) void libraryAct(view, state, "library_server_choose", { name: server.name, fingerprint: picked });
  }, "btn btn--primary btn--sm");
  return [note, group, choose];
}
async function libraryLogin(name, agent) {
  const started = handNow();
  try {
    const command = await invoke("library_server_login", { name, agent }, { hand: flowHand(started) });
    await openSkillTerminal(command, skillsReport?.policy);
  } catch (error) { showError(skillsError(error)); }
}

async function selectSkillFamily(view, id, variantId = null) {
  const state = wireSkillsView(view);
  const family = skillsReport?.families?.find((one) => one.id === id);
  if (!family) return;
  state.tab = "skills";
  view.classList.add("has-detail");
  state.selected.skills = id; const generation = ++state.generation;
  state.painted = `skills:${id}`;
  filterLibraryList(view, state);
  openLibraryDetail(view, state);
  const host = view.querySelector(".skills-detail-content");
  view.querySelector(".skills-detail-empty").hidden = true; host.hidden = false;
  host.replaceChildren(skillElement("p", "", skillText("loading")));
  try {
    const variant = family.variants.find((v) => v.id === variantId) ?? storeVariant(family) ?? family.variants[0];
    const detail = await invoke("skill_detail", { id: variant.id });
    if (generation !== state.generation || !view.isConnected) return;
    const record = librarySkillRecord(family.name);
    const parts = [libraryDetailBack(view, state), skillElement("p", "lib-eyebrow", skillText("detail")), skillElement("h2", "lib-detail-name", family.name)];
    if (family.variants.length > 1) {
      const select = skillElement("select", "skills-variant"); select.setAttribute("aria-label", skillText("variant"));
      for (const v of family.variants) {
        const option = document.createElement("option"); option.value = v.id; option.selected = v.id === variant.id;
        option.textContent = `${v.source_label} · ${v.version ?? skillText("unversioned")}`; select.append(option);
      }
      select.addEventListener("change", () => void selectSkillFamily(view, id, select.value)); parts.push(select);
    }
    parts.push(skillElement("p", "lib-path skills-detail-path", variant.file));
    if (record?.pick?.length) parts.push(...librarySkillPickBlock(view, state, family, record));
    if (family.outdated_ids?.includes(variant.id)) parts.push(skillElement("p", "lib-note", skillText("outdated", { latest: family.latest_version })));
    const actions = skillElement("div", "lib-actions");
    actions.append(libraryButton(t("library.skill.edit", "편집기로 열기"), () => void openFile(variant.file).catch(showError), "btn btn--sm", "pencil"));
    actions.append(libraryButton(skillText("reveal"), () => void invoke("skill_reveal", { path: variant.file }).catch(showError), "btn btn--sm", "folder-open"));
    if (family.bundled_name) {
      actions.append(libraryButton(skillText("bundledSync"), () => void installRequiredSkill(view, family.bundled_name), "btn btn--sm", "refresh"));
    } else if (storeVariant(family)) {
      actions.append(libraryButton(skillText("update"), () => void prepareSkillInstall(view, [family.name], [], "update"), "btn btn--sm", "refresh"));
    }
    if (!storeVariant(family) && variant.source_kind !== "plugin") {
      actions.append(libraryButton(t("library.skill.share", "모든 에이전트에 공유"), () => void libraryAct(view, state, "library_skill_import", { path: variant.directory }), "btn btn--sm", "share"));
    }
    if (storeVariant(family)) {
      actions.append(libraryButton(t("library.delete", "삭제…"), () => confirmLibraryDelete(view, state, { family }), "btn btn--sm btn--halt", "trash"));
    }
    parts.push(actions);
    const usage = family.usage ?? {};
    parts.push(libraryFacts([
      [t("library.skill.origin", "출처"), skillOrigin(family)],
      [skillText("evidence"), usage.count_7d ? skillText("usage", { count: usage.count_7d, last: agoWord(usage.last_used_ms, Date.now()), agents: (usage.agents ?? []).join(", ") }) : skillText("unused")],
      [t("library.skill.version", "버전"), variant.version ?? ""],
    ]));
    const seen = new Set(skillSeenBy(family).map((agent) => agent.id));
    const head = skillElement("h3", "lib-section");
    head.append(document.createTextNode(t("library.skill.agents", "보는 에이전트")), skillElement("span", "lib-quiet", `${seen.size}/${libraryAgents().length}`));
    const list = skillElement("ul", "lib-agent-list");
    for (const agent of libraryAgents()) {
      const item = skillElement("li", "lib-agent-row");
      item.append(agentIcon({ id: agent.id, name: agent.label, favicon_domain: agent.favicon_domain }), skillElement("span", "lib-agent-name", agent.label));
      item.append(statusNode(seen.has(agent.id) ? { tone: "ok", text: t("library.agent.has", "봄") } : { tone: "off", text: t("library.agent.notSeen", "못 봄") }));
      item.dataset.tip = libraryAgentHow(agent);
      list.append(item);
    }
    parts.push(head, list);
    const evidence = skillElement("div", "skills-detail-evidence");
    for (const event of detail?.evidence ?? []) {
      const line = skillElement("p", "", `${event.agent} · ${event.pane} · ${new Date(event.at_ms).toLocaleString()}`);
      line.dataset.tip = event.source; evidence.append(line);
    }
    if (evidence.childElementCount) parts.push(evidence);
    const markdown = skillElement("div", "md-page skills-markdown");
    parts.push(markdown);
    host.replaceChildren(...parts);
    const previous = mdWhere;
    try { mdWhere = { base: variant.directory, page: markdown }; paintMarkdownView(markdown, detail?.markdown ?? ""); } finally { mdWhere = previous; }
  } catch (error) { if (generation === state.generation) host.replaceChildren(skillElement("p", "skills-error", skillsError(error))); }
}
function librarySkillPickBlock(view, state, family, record) {
  const note = skillElement("div", "lib-note is-you");
  note.append(skillElement("strong", "", t("library.pick.title", "하나 고르기")), document.createTextNode(` — ${t("library.pick.skillBody", "같은 이름의 스킬이 다른 내용으로 있습니다. 고른 내용이 공통 저장소에 남고, 다른 내용은 다시 묻지 않습니다.")}`));
  const group = skillElement("div", "lib-pick");
  group.setAttribute("role", "radiogroup");
  const option = (value, title, line, checked) => {
    const label = skillElement("label", "lib-pick-option");
    const input = document.createElement("input"); input.type = "radio"; input.name = `lib-skill-pick-${family.name}`; input.value = value; input.checked = checked;
    const words = skillElement("span", "lib-pick-words"); words.append(skillElement("strong", "", title), skillElement("span", "lib-quiet is-mono", line));
    label.append(input, words); group.append(label);
  };
  option("", t("library.pick.store", "공통 저장소의 내용 그대로"), storeVariant(family)?.file ?? "", true);
  for (const candidate of record.pick) option(candidate.path, libraryWho(candidate.agent), candidate.path, false);
  const choose = libraryButton(t("library.pick.apply", "이것으로 맞추기"), () => {
    const picked = group.querySelector("input:checked")?.value ?? "";
    void libraryAct(view, state, "library_skill_choose", { name: family.name, path: picked || null });
  }, "btn btn--primary btn--sm");
  return [note, group, choose, ...librarySkillAlignButtons(view, state, family, record)];
}
/* 「저장소 것으로 맞추기」 (2026-11-13): an agent that reads the common store
 * by itself still lists its own copy of the name first, so choosing the
 * store's text above leaves it reading its copy. One button per such agent
 * keeps that copy aside and takes it out of the agent's home; the page names
 * the skill and the agent, and the keeper finds the folder. The person's
 * alone: the button carries the mark, the command is on the second wall. */
function librarySkillAlignButtons(view, state, family, record) {
  const native = new Set((libraryReport?.agents ?? []).filter((agent) => agent.skills === "native").map((agent) => agent.id));
  const agents = [...new Set(record.pick.map((candidate) => candidate.agent))].filter((agent) => native.has(agent));
  return agents.map((agent) => {
    const who = libraryWho(agent);
    const button = libraryButton(t("library.pick.alignStore", "저장소 것으로 맞추기 · {{who}}", { who }), () => {
      const started = handNow();
      void libraryAct(view, state, "library_skill_align", { name: family.name, agent }, { hand: flowHand(started) });
    }, "btn btn--sm", "refresh");
    button.dataset.personOnly = "";
    button.dataset.tip = t("library.pick.alignTip", "{{who}}의 이 사본을 보관 폴더에 남기고 휴지통으로 옮깁니다. 그 뒤 {{who}}는 공통 저장소의 것을 씁니다.", { who });
    return button;
  });
}

/* ---- acting --------------------------------------------------------------------- */
async function libraryAct(view, state, command, args, options = undefined) {
  try {
    const answer = await invoke(command, args, options);
    if (answer && typeof answer === "object" && Array.isArray(answer.servers)) libraryReport = answer;
    // A skill moved on disk: the discovery reads its folders again. A
    // server's change is all in the answer.
    if (command.startsWith("library_skill") || command === "library_undo" || command === "library_pause") await refreshSkills(true);
    else for (const tab of tabs.filter((one) => one.kind === "skills")) paintSkillsView(docHost(tab.pane, "skills"));
    const newest = libraryReport?.log?.find((row) => row.undo);
    const done = newest && Date.now() - newest.at_ms < LIBRARY_TOAST_MS ? newest : null;
    libraryToast(view, state, done ? libraryLogWords(done) : t("library.done", "반영했습니다"), done ? () => libraryAct(view, state, "library_undo", { id: done.id }) : null);
    return answer;
  } catch (error) {
    libraryToast(view, state, skillsError(error), null);
    return null;
  }
}
function libraryToast(view, state, words, undo) {
  const toast = view.querySelector(".lib-toast");
  toast.replaceChildren(skillElement("span", "lib-toast-words", words));
  if (undo) toast.append(libraryButton(t("library.undo", "되돌리기"), () => { toast.classList.remove("is-on"); void undo(); }, "btn btn--sm", "undo-2"));
  const close = libraryButton("", () => toast.classList.remove("is-on"), "btn btn--ghost btn--sm", "x");
  labelButton(close, t("library.close", "닫기"));
  toast.append(close);
  toast.classList.add("is-on");
  clearTimeout(state.toastTimer);
  state.toastTimer = setTimeout(() => toast.classList.remove("is-on"), LIBRARY_TOAST_MS);
}
async function toggleLibraryPause(view, state) {
  await libraryAct(view, state, "library_pause", { paused: !libraryReport?.paused });
}

/* ---- dialogs -------------------------------------------------------------------- */
function openLibraryDialog(view, title, about, body, footer) {
  const scrim = view.querySelector(".lib-scrim");
  const dialog = skillElement("div", "lib-dialog");
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  const head = skillElement("header", "lib-dialog-head");
  const heading = skillElement("h2", "", title);
  heading.id = `lib-dialog-${Date.now()}`;
  dialog.setAttribute("aria-labelledby", heading.id);
  head.append(heading);
  if (about) head.append(skillElement("p", "lib-quiet", about));
  const inner = skillElement("div", "lib-dialog-body"); inner.append(...body);
  const foot = skillElement("footer", "lib-dialog-foot"); foot.append(...footer);
  dialog.append(head, inner, foot);
  scrim.replaceChildren(dialog);
  scrim.hidden = false;
  scrim.onclick = (event) => { if (event.target === scrim) closeLibraryDialog(view); };
  dialog.addEventListener("keydown", (event) => {
    if (event.key !== "Tab") return;
    const focusable = [...dialog.querySelectorAll("button, input, textarea, select, summary")].filter((node) => !node.disabled && node.offsetParent !== null);
    if (!focusable.length) return;
    if (event.shiftKey && document.activeElement === focusable[0]) { event.preventDefault(); focusable.at(-1).focus(); }
    else if (!event.shiftKey && document.activeElement === focusable.at(-1)) { event.preventDefault(); focusable[0].focus(); }
  });
  (dialog.querySelector("[data-autofocus]") ?? dialog.querySelector("input, textarea, button"))?.focus();
  return dialog;
}
function closeLibraryDialog(view) {
  const scrim = view.querySelector(".lib-scrim");
  scrim.hidden = true; scrim.replaceChildren();
  view.querySelector(".lib-add")?.focus();
}
function libraryField(label, control, hint = null) {
  const field = skillElement("label", "lib-field");
  field.append(skillElement("span", "lib-field-label", label), control);
  if (hint) field.append(skillElement("span", "lib-quiet", hint));
  return field;
}
function libraryInput(placeholder, value = "", type = "text") {
  const input = document.createElement("input");
  input.type = type; input.placeholder = placeholder; input.value = value; input.autocomplete = "off"; input.spellcheck = false;
  input.className = "lib-input";
  return input;
}
function librarySegments(options, picked, change) {
  const group = skillElement("div", "lib-filters");
  group.setAttribute("role", "group");
  const paint = (current) => {
    group.replaceChildren(...options.map(([value, label]) => {
      const button = skillElement("button", "lib-seg", label); button.type = "button";
      button.setAttribute("aria-pressed", String(value === current));
      button.addEventListener("click", () => { paint(value); change(value); });
      return button;
    }));
  };
  paint(picked);
  return group;
}

/* A command line as words: quotes keep spaces, a backslash keeps the next
 * character. What a person pastes from a README is what this reads. */
function splitCommandLine(line) {
  const words = []; let word = ""; let quote = null; let pending = false;
  for (let at = 0; at < line.length; at++) {
    const glyph = line[at];
    if (glyph === "\\" && quote !== "'" && at + 1 < line.length) { word += line[++at]; pending = true; continue; }
    if (quote) { if (glyph === quote) quote = null; else word += glyph; continue; }
    if (glyph === "\"" || glyph === "'") { quote = glyph; pending = true; continue; }
    if (/\s/.test(glyph)) { if (pending || word) { words.push(word); word = ""; pending = false; } continue; }
    word += glyph; pending = true;
  }
  if (pending || word) words.push(word);
  return words;
}

function openLibraryAdd(view, state, { server = null } = {}) {
  const editing = Boolean(server);
  let kind = editing ? "mcp" : state.tab === "skills" ? "skill" : "mcp";
  let how = "form";
  let from = "repo";
  const nameInput = libraryInput(t("library.add.namePlaceholder", "github"), server?.name ?? "");
  nameInput.dataset.autofocus = "true";
  let transport = server?.kind ?? "stdio";
  const lineInput = libraryInput(transport === "stdio" ? "npx -y @modelcontextprotocol/server-github" : "https://api.example.com/mcp", server?.summary ?? "");
  const lineLabel = skillElement("span", "lib-field-label");
  const secrets = skillElement("div", "lib-secret-rows");
  const addSecret = (name = "", known = false) => {
    const row = skillElement("div", "lib-secret-row");
    const key = libraryInput(t("library.add.secretName", "이름"), name);
    const value = libraryInput(known ? t("library.add.secretKeep", "비워 두면 그대로") : t("library.add.secretValue", "값 — 화면·기록에 안 남음"), "", "password");
    const drop = libraryButton("", () => row.remove(), "btn btn--ghost btn--sm", "x");
    labelButton(drop, t("library.add.secretDrop", "이 줄 빼기"));
    row.append(key, value, drop);
    secrets.append(row);
  };
  for (const name of server?.secrets ?? []) addSecret(name, true);
  const secretsLabel = skillElement("span", "lib-field-label");
  const moreSecret = libraryButton(t("library.add.secretMore", "더하기"), () => addSecret(), "btn btn--ghost btn--sm", "plus");
  const paint = () => {
    lineLabel.textContent = transport === "stdio" ? t("library.add.command", "명령") : t("library.add.address", "주소");
    secretsLabel.textContent = transport === "stdio" ? t("library.mcp.env", "환경 변수") : t("library.mcp.headers", "헤더");
    lineInput.placeholder = transport === "stdio" ? "npx -y @modelcontextprotocol/server-github" : "https://api.example.com/mcp";
  };
  const transportPick = librarySegments([["stdio", t("library.kind.stdio", "로컬 실행")], ["http", t("library.kind.http", "원격 HTTP")], ["sse", t("library.kind.sse", "원격 SSE")]], transport, (value) => { transport = value; paint(); });
  const lineField = skillElement("label", "lib-field"); lineField.append(lineLabel, lineInput);
  const secretsField = skillElement("div", "lib-field"); secretsField.append(secretsLabel, secrets, moreSecret);
  const formPane = skillElement("div", "lib-pane");
  formPane.append(libraryField(t("library.add.name", "이름"), nameInput), libraryField(t("library.mcp.kind", "실행"), transportPick), lineField, secretsField);
  if (editing) formPane.append(skillElement("p", "lib-quiet", t("library.add.editNote", "명령·주소를 그대로 두면 지금 값이 유지됩니다. 비밀 값은 비워 두면 그대로입니다.")));
  paint();
  const json = document.createElement("textarea");
  json.className = "lib-json"; json.spellcheck = false;
  json.placeholder = "{ \"mcpServers\": { \"github\": { \"command\": \"npx\", \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"] } } }";
  json.setAttribute("aria-label", t("library.add.json", "JSON 붙여넣기"));
  const jsonRead = skillElement("div", "lib-result", t("library.add.jsonHint", "MCP 서버 문서에 흔한 mcpServers 모양을 그대로 붙여 넣으면 이름과 실행 방식을 읽어 냅니다."));
  let jsonTimer = 0;
  json.addEventListener("input", () => {
    clearTimeout(jsonTimer);
    jsonTimer = setTimeout(async () => {
      const found = await invoke("library_paste_read", { text: json.value }).catch(() => []);
      jsonRead.replaceChildren();
      if (!found.length) { jsonRead.textContent = json.value.trim() ? t("library.err.pasteEmpty", "붙여 넣은 내용에서 서버를 찾지 못했습니다.") : t("library.add.jsonHint", "MCP 서버 문서에 흔한 mcpServers 모양을 그대로 붙여 넣으면 이름과 실행 방식을 읽어 냅니다."); return; }
      jsonRead.append(skillElement("strong", "", t("library.add.jsonFound", "서버 {{count}}개", { count: found.length })));
      for (const row of found) jsonRead.append(skillElement("span", "lib-result-line is-mono", `${row.name} · ${libraryKindWord(row.kind)} · ${row.summary}${row.secrets.length ? ` · ${row.secrets.join(", ")}` : ""}`));
    }, 250);
  });
  const jsonPane = skillElement("div", "lib-pane"); jsonPane.hidden = true; jsonPane.append(json, jsonRead);
  const howPick = librarySegments([["form", t("library.add.form", "직접 입력")], ["json", t("library.add.json", "JSON 붙여넣기")]], how, (value) => { how = value; formPane.hidden = value !== "form"; jsonPane.hidden = value !== "json"; });
  const mcpPane = skillElement("div", "lib-pane");
  if (!editing) mcpPane.append(howPick);
  mcpPane.append(formPane, jsonPane);

  const repo = libraryInput("https://github.com/acme/agent-skills");
  const repoChoices = skillElement("div", "lib-checks"); repoChoices.hidden = true;
  const repoCommand = skillElement("pre", "lib-command");
  const repoCommandBox = document.createElement("details"); repoCommandBox.className = "lib-command-box";
  repoCommandBox.append(skillElement("summary", "", t("library.add.showCommand", "실행할 명령 보기")), repoCommand);
  const repoNames = () => [...repoChoices.querySelectorAll("input:checked")].map((input) => input.value);
  const paintRepoCommand = () => { repoCommand.textContent = `npx skills add ${repo.value.trim()} ${repoNames().map((name) => `--skill ${name}`).join(" ")} --agent codex --global`.replace(/\s+/g, " "); };
  repo.addEventListener("input", paintRepoCommand);
  const readRepo = libraryButton(t("library.add.readList", "목록 읽기"), async () => {
    readRepo.disabled = true; repoChoices.hidden = false; repoChoices.replaceChildren(skillElement("p", "lib-quiet", t("library.add.reading", "저장소의 스킬 목록을 읽는 중… (처음엔 npx가 도구를 받아 옵니다)")));
    try {
      const names = await invoke("library_skill_list", { repository: repo.value.trim() });
      repoChoices.replaceChildren(skillElement("p", "lib-quiet", t("library.add.found", "스킬 {{count}}개를 찾았습니다", { count: names.length })));
      for (const name of names) {
        const label = skillElement("label", "lib-check-row"); const input = document.createElement("input");
        input.type = "checkbox"; input.value = name; input.checked = true; input.addEventListener("change", paintRepoCommand);
        label.append(input, document.createTextNode(name)); repoChoices.append(label);
      }
    } catch (error) { repoChoices.replaceChildren(skillElement("p", "skills-error", skillsError(error))); }
    finally { readRepo.disabled = false; paintRepoCommand(); }
  }, "btn btn--sm", "download");
  const repoRow = skillElement("div", "lib-inline"); repoRow.append(repo, readRepo);
  const repoPane = skillElement("div", "lib-pane"); repoPane.append(libraryField(t("library.add.repository", "저장소 주소"), repoRow, t("library.add.typedNote", "설치 명령을 새 터미널에 입력해 둡니다. Enter는 직접 누릅니다.")), repoChoices, repoCommandBox);
  const folder = libraryInput("~/Downloads/my-skill");
  const pickFolder = libraryButton(t("library.add.pickFolder", "고르기…"), async () => {
    const picked = await openPathBrowser({ mode: "folder" });
    const path = Array.isArray(picked) ? picked[0] : picked;
    if (path) folder.value = path;
  }, "btn btn--sm", "folder-open");
  const folderRow = skillElement("div", "lib-inline"); folderRow.append(folder, pickFolder);
  const folderPane = skillElement("div", "lib-pane"); folderPane.hidden = true;
  folderPane.append(libraryField(t("library.add.folder", "폴더"), folderRow, t("library.add.folderHint", "폴더 안에 SKILL.md가 있으면 그 폴더 이름으로 공통 저장소에 복사합니다.")));
  const newName = libraryInput("release-notes"); const newAbout = libraryInput(t("library.add.newAboutPlaceholder", "언제 쓰는 스킬인지 한 줄"));
  const newPane = skillElement("div", "lib-pane"); newPane.hidden = true;
  newPane.append(libraryField(t("library.add.name", "이름"), newName, t("library.add.newHint", "공통 저장소에 SKILL.md를 만들고 편집기로 엽니다.")), libraryField(t("library.add.newAbout", "설명"), newAbout));
  const fromPick = librarySegments([["repo", t("library.add.fromRepo", "저장소 주소")], ["folder", t("library.add.fromFolder", "폴더")], ["new", t("library.add.fromNew", "새로 만들기")]], from, (value) => {
    from = value; repoPane.hidden = value !== "repo"; folderPane.hidden = value !== "folder"; newPane.hidden = value !== "new"; paintSubmit();
  });
  const skillPane = skillElement("div", "lib-pane"); skillPane.append(fromPick, repoPane, folderPane, newPane);

  const kindPick = librarySegments([["mcp", t("library.tab.mcp", "MCP 서버")], ["skill", t("library.tab.skills", "스킬")]], kind, (value) => { kind = value; mcpPane.hidden = value !== "mcp"; skillPane.hidden = value !== "skill"; paintSubmit(); });
  mcpPane.hidden = kind !== "mcp"; skillPane.hidden = kind !== "skill";
  const status = skillElement("p", "lib-dialog-status", ""); status.setAttribute("role", "status");
  const submit = libraryButton("", () => void submitLibraryAdd(), "btn btn--primary");
  const paintSubmit = () => {
    submit.textContent = editing ? t("library.add.save", "저장") : kind === "skill" && from === "repo" ? t("library.add.install", "터미널에서 설치") : kind === "skill" && from === "new" ? t("library.add.create", "만들기") : t("library.add", "추가");
  };
  paintSubmit();
  const cancel = libraryButton(t("library.cancel", "취소"), () => closeLibraryDialog(view), "btn");
  const hint = skillElement("span", "lib-quiet lib-dialog-hint", t("library.add.hint", "공통 저장소에 넣으면 ZeroCode 안의 모든 에이전트가 봅니다. 이미 열린 세션은 다시 열면 보입니다."));
  const body = editing ? [mcpPane, status] : [kindPick, mcpPane, skillPane, status];
  openLibraryDialog(view, editing ? t("library.add.editTitle", "{{name}} 고치기", { name: server.name }) : t("library.add.title", "추가"), null, body, [hint, cancel, submit]);

  async function submitLibraryAdd() {
    status.textContent = "";
    if (kind === "mcp" && how === "json" && !editing) {
      const done = await libraryAct(view, state, "library_paste_add", { text: json.value });
      if (done) { closeLibraryDialog(view); state.tab = "mcp"; paintSkillsView(view); }
      return;
    }
    if (kind === "mcp") {
      const name = nameInput.value.trim();
      const words = splitCommandLine(lineInput.value.trim());
      if (!name) { nameInput.focus(); return; }
      if (!words.length) { lineInput.focus(); return; }
      const pairs = {};
      for (const row of secrets.querySelectorAll(".lib-secret-row")) {
        const [key, value] = row.querySelectorAll("input");
        if (key.value.trim()) pairs[key.value.trim()] = value.value;
      }
      const server_ = transport === "stdio"
        ? { type: "stdio", command: words[0], args: words.slice(1), env: pairs }
        : { type: transport, url: words[0], headers: pairs };
      const done = await libraryAct(view, state, "library_server_save", { name, server: server_, previous: server?.name ?? null, shown: server?.summary ?? null });
      if (done) { closeLibraryDialog(view); selectLibraryServer(view, state, name); }
      return;
    }
    if (from === "repo") {
      const names = repoNames();
      if (!names.length) { readRepo.focus(); status.textContent = skillText("selectTargets"); return; }
      closeLibraryDialog(view);
      await prepareSkillInstall(view, names, ["codex"], "install", repo.value.trim() || null);
      return;
    }
    if (from === "folder") {
      if (!folder.value.trim()) { folder.focus(); return; }
      const done = await libraryAct(view, state, "library_skill_import", { path: folder.value.trim() });
      if (done) closeLibraryDialog(view);
      return;
    }
    if (!newName.value.trim()) { newName.focus(); return; }
    try {
      const path = await invoke("library_skill_create", { name: newName.value.trim(), description: newAbout.value.trim() });
      closeLibraryDialog(view);
      await refreshSkills(true);
      await openFile(path);
    } catch (error) { status.textContent = skillsError(error); }
  }
}

function confirmLibraryDelete(view, state, { server = null, family = null }) {
  const name = server?.name ?? family?.name;
  const list = skillElement("ul", "lib-delete-list");
  const row = (where, what, mono = true) => { const item = skillElement("li", ""); item.append(skillElement("span", mono ? "is-mono" : "", where), skillElement("span", "lib-quiet", what)); list.append(item); };
  let copies = null;
  let copiesLabel = null;
  if (server) {
    row(`${libraryReport?.store_mcp ?? "~/.agents/mcp.json"}`, t("library.delete.storeServer", "항목 빼기"));
    for (const agent of (server.agents ?? []).filter((one) => one.state === "has")) row(libraryWho(agent.id), t("library.delete.fromAgent", "그 에이전트 설정에서 빼기 · 바꾸기 전 백업"), false);
  } else {
    row(storeVariant(family)?.directory ?? name, t("library.delete.trash", "휴지통으로"));
    const others = family.variants.filter((variant) => variant.source_id !== LIBRARY_STORE_ROOT && variant.source_kind === "home");
    if (others.length) {
      const label = skillElement("label", "lib-check-row");
      copies = document.createElement("input"); copies.type = "checkbox";
      label.append(copies, document.createTextNode(t("library.delete.copies", "에이전트 폴더의 사본 {{count}}개도 휴지통으로 (이 Mac의 Claude 폴더는 그대로)", { count: others.length })));
      copiesLabel = label;
    }
  }
  const body = [list];
  if (copiesLabel) body.push(copiesLabel);
  body.push(skillElement("p", "lib-quiet", t("library.delete.undo", "「최근 변경」에서 되돌릴 수 있습니다.")));
  const cancel = libraryButton(t("library.cancel", "취소"), () => closeLibraryDialog(view), "btn");
  cancel.dataset.autofocus = "true";
  const go = libraryButton(t("library.delete.go", "삭제"), async () => {
    const started = handNow();
    go.disabled = true;
    const done = server
      ? await libraryAct(view, state, "library_server_remove", { name }, { hand: flowHand(started) })
      : await libraryAct(view, state, "library_skill_remove", { name, copies: Boolean(copies?.checked) }, { hand: flowHand(started) });
    closeLibraryDialog(view);
    if (done) { state.selected[state.tab] = null; state.painted = null; state.detailOpen = false; paintSkillsView(view); }
  }, "btn btn--halt", "trash");
  const dialog = openLibraryDialog(view, server ? t("library.delete.titleServer", "MCP 서버 {{name}}을(를) 삭제할까요?", { name }) : t("library.delete.titleSkill", "스킬 {{name}}을(를) 삭제할까요?", { name }),
    t("library.delete.about", "공통 저장소에서 지워 ZeroCode 안의 모든 에이전트에서 사라집니다."), body, [cancel, go]);
  // A removal is the person's: an agent pressing in the window is refused here and by the backend.
  dialog.dataset.personOnly = "";
}

/* ---- terminals: the npx road, kept for the update and the repository install -- */
async function openSkillTerminal(command, policy = skillsReport?.policy) {
  if (!policy) { await refreshSkills(); policy = skillsReport?.policy; }
  if (!policy || /[\r\n]/.test(command)) throw new Error(skillText("invalidPlan"));
  setSettingsOpen(false);
  const term = await invoke("open_term_tab", { rows: policy.terminal_rows, cols: policy.terminal_cols, plain: true });
  mountTermTab(term);
  // Typed, never run: the Enter is the person's.
  await invoke("term_text", { term, text: command });
  skillsInstallTerm = term; skillsNeedsRescan = true;
  watchSkillInstall(term, skillsReport?.policy);
  return term;
}
async function prepareSkillInstall(view, names, agents, action = "install", repository = null) {
  try {
    const plan = await invoke("skill_install_plan", { names, agents, action, repository });
    await openSkillTerminal(plan.command, { terminal_rows: plan.rows, terminal_cols: plan.cols });
  } catch (error) {
    const note = view.querySelector(".skills-error"); note.hidden = false; note.textContent = skillsError(error);
  }
}
window.addEventListener("focus", () => {
  if (skillsNeedsRescan && tabs.some((tab) => tab.kind === "skills" && stillShowing(tab))) void refreshSkills(true);
});
/* The keeper moved something: the page shows it if it is showing, and reads
 * again when it is next opened if it is not. */
listen("library:changed", () => {
  if (tabs.some((tab) => tab.kind === "skills" && stillShowing(tab))) void refreshSkills(true);
  else skillsNeedsRescan = true;
});

function skillInstallSummary(outcomes) {
  const labels = (state) => outcomes.filter((row) => row.state === state).map((row) => row.label);
  const written = [...new Set([...labels("written"), ...labels("unchanged")])];
  const kept = [...new Set(labels("kept"))];
  const failed = outcomes.filter((row) => row.state === "failed");
  const parts = [];
  if (written.length > 0) parts.push(t("orch.installedIn", "{{agents}}에 설치됨", { agents: written.join(" · ") }));
  if (kept.length > 0) parts.push(t("orch.installKept", "{{agents}}: 다른 파일이 있어 그대로 둠", { agents: kept.join(" · ") }));
  for (const row of failed) parts.push(`${row.label}: ${row.detail}`);
  if (parts.length === 0) {
    return t("orch.installNoAgents", "설치할 에이전트가 없습니다. 에이전트를 설치한 뒤 다시 확인하세요.");
  }
  return parts.join(" / ");
}

async function installBundledSkill(name, note, recheck) {
  note.hidden = true;
  try {
    const outcomes = await invoke("install_bundled_skill", { name });
    note.textContent = skillInstallSummary(outcomes ?? []);
  } catch (error) {
    note.textContent = String(error);
  }
  note.hidden = false;
  await recheck();
}


function releaseSkillsView(tab) {
  resumeSkillsOnboarding();
  const view = groups.get(tab.pane)?.skillsView;
  const state = view && skillsViews.get(view);
  if (!state) return;
  state.generation++; state.selected = { skills: null, mcp: null }; state.painted = null; state.detailOpen = false;
  for (const part of view.querySelectorAll(".lib-part")) part.replaceChildren();
  state.rows.skills.clear(); state.rows.mcp.clear();
  view.querySelector(".skills-detail-content").replaceChildren();
  view.querySelector(".skills-detail-content").hidden = true;
  view.querySelector(".skills-detail-empty").hidden = false;
  view.querySelector(".lib-scrim").hidden = true;
  view.querySelector(".lib-scrim").replaceChildren();
  view.classList.remove("has-detail");
}

function resumeSkillsOnboarding() {
  if (!skillsOnboardingSuspended) return;
  skillsOnboardingSuspended = false;
  paintOnboarding(); showModal(el("onb-scrim"));
  for (const view of document.querySelectorAll(".skills-view")) view.querySelector(".skills-onboarding-return").hidden = true;
}

// One bounded observer follows the most recently prepared install. An idle
// shell before Enter is not completion; observe a child first, then its exit.
function watchSkillInstall(term, policy) {
  if (skillsInstallWatch) clearTimeout(skillsInstallWatch.timer);
  skillsInstallWatch = null;
  if (!policy?.install_poll_ms || !policy?.install_watch_ms) return;
  const watch = { term, started: false, until: Date.now() + policy.install_watch_ms, timer: null };
  skillsInstallWatch = watch;
  async function pollSkillInstall() {
    if (skillsInstallWatch !== watch) return;
    if (Date.now() >= watch.until) { skillsInstallWatch = null; return; }
    try {
      const busy = await invoke("term_has_running_process", { term });
      if (skillsInstallWatch !== watch) return;
      if (busy === null) { skillsInstallWatch = null; return; }
      if (busy) watch.started = true;
      else if (watch.started) {
        skillsInstallWatch = null; skillsNeedsRescan = true;
        await refreshSkills(true); return;
      }
    } catch { skillsInstallWatch = null; return; }
    watch.timer = setTimeout(pollSkillInstall, policy.install_poll_ms);
  }
  watch.timer = setTimeout(pollSkillInstall, policy.install_poll_ms);
}

async function installRequiredSkill(view, name) {
  const buttons = [...view.querySelectorAll(".skills-required button, .skills-bundled button")];
  for (const button of buttons) button.disabled = true;
  try {
    await installBundledSkill(name, view.querySelector(".skills-native-status"), () => refreshSkills(true));
  } finally { for (const button of buttons) button.disabled = false; }
}
/* ---- 아티팩트 / what agents made, with where it came from (t-2720) --------
 *
 * Orca 갭 #1. Orca의 `artifacts` 뷰는 세션 하나를 출처로 삼는 파일 그리드다
 * (Collection·DetailDrawer·Actions). 이 판은 같은 세 조각에 셋을 더 얹는다 —
 * 출처가 1급이라 카드·작업·워크트리로 바로 가고(왕복), 워커 보고서가 `/tmp`를
 * 떠나 앱 저장소에 보존 기간과 함께 남으며, 검색은 본문까지 간다(백엔드의 회상
 * 색인). 카탈로그·스캔·보존은 Rust(`artifact_runtime`)의 것이고, 이 파일이 하는
 * 일은 그 답을 **한 번** 받아 걸러 그리는 것뿐이다 — 종류·출처·검색 한 글자는
 * 창 안에서 고르고 백엔드를 다시 부르지 않는다.
 *
 * 그리기의 규칙은 지식 그래프·보드와 같다: 키 DOM. 카드는 풀에서 꺼내 제자리에서
 * 갈아입고(`dressArtifactCard`), 필터 전환은 노드를 만들지 않으며(실측 핀:
 * 생성 0), 보이는 카드만 미리보기를 청한다(가상화). 숫자는 전부 토큰이다. */

/* 하나뿐인 탭 — 보드와 같은 이유로 id가 고정이다: 카탈로그 하나의 그림 하나. */
const ARTIFACTS_TAB = Object.freeze({ id: "artifacts", kind: "artifacts" });
/* 시각 수치의 주소. 값은 tokens.css 한 곳에 있고 판을 지을 때 한 번 읽는다. */
const ARTIFACT_TOKENS = Object.freeze({
  cardMin: "--artifact-card-min",
  cardHeight: "--artifact-card-height",
  faceRatio: "--artifact-face-ratio",
  gap: "--artifact-card-gap",
  overscan: "--artifact-overscan",
  drawerMin: "--artifact-drawer-min",
  tierWide: "--artifact-tier-wide",
  tierCompact: "--artifact-tier-compact",
  thumbCache: "--artifact-thumb-cache",
  searchDebounce: "--artifact-search-debounce",
  groupHead: "--artifact-group-head",
  cardPlainHeight: "--artifact-card-plain-height",
  outlineScreens: "--artifact-outline-screens",
  outlineOffset: "--artifact-outline-offset",
  outlineLongChars: "--artifact-outline-long-chars",
  taskRow: "--artifact-task-row-height",
  tierRail: "--artifact-tier-rail",
  listMin: "--artifact-list-min",
  gripStep: "--artifact-grip-step",
  readerFirstBlocks: "--artifact-reader-first-blocks",
  readerBatchBlocks: "--artifact-reader-batch-blocks",
  readerTextSlice: "--artifact-reader-text-slice",
});
const ARTIFACT_KIND_GLYPH = Object.freeze({
  report: "ft-file-text",
  screenshot: "image",
  evidence: "camera",
  export: "download",
  transcript: "list",
  page: "ft-file-code",
  document: "book",
  web: "globe",
  other: "file",
});
/* 낱말은 행이 들고 다니고 `t`가 갈아입힌다 — 지식 그래프의 깃발과 같은 문법. */
const ARTIFACT_KIND_WORDS = Object.freeze({
  report: { key: "artifacts.kind.report", word: "보고서" },
  screenshot: { key: "artifacts.kind.screenshot", word: "스크린샷" },
  evidence: { key: "artifacts.kind.evidence", word: "증거" },
  export: { key: "artifacts.kind.export", word: "내보내기" },
  transcript: { key: "artifacts.kind.transcript", word: "대화록" },
  page: { key: "artifacts.kind.page", word: "페이지" },
  document: { key: "artifacts.kind.document", word: "문서" },
  web: { key: "artifacts.kind.web", word: "claude.ai" },
  other: { key: "artifacts.kind.other", word: "기타" },
});
/* 보고서의 하위 종류(t-36910) — 백엔드 `ReportSubtype`의 낱말 다섯이고, 카드의 칩이
 * 입는다. 행이 종류를 말하지 않으면(옛 답) 보고서다. */
const ARTIFACT_SUBTYPE_WORDS = Object.freeze({
  report: { key: "artifacts.subtype.report", word: "보고서" },
  review: { key: "artifacts.subtype.review", word: "리뷰" },
  brief: { key: "artifacts.subtype.brief", word: "브리프" },
  handover: { key: "artifacts.subtype.handover", word: "인계" },
  proposal: { key: "artifacts.subtype.proposal", word: "제안" },
});
/* 상태를 말하는 두 낱말 — 글리프 옆에 늘 낱말이 선다(색만으로 말하지 않는다). */
const ARTIFACT_STATUS_WORDS = Object.freeze({
  pass: { glyph: "✓", key: "artifacts.status.pass", word: "통과" },
  fail: { glyph: "✕", key: "artifacts.status.fail", word: "실패" },
});
/* 시험 한 번의 결말 넷(t-36910 2단계) — 런타임 `Verdict`의 낱말이다. 의도한 실패는 실패의
 * 붉은색이 아니라 회색 ✕로 서고(색은 CSS가 `data-verdict`로 고른다), 어느 쪽도 말할 수 없으면
 * ◌다. 앞의 둘은 위 표의 낱말 그대로다. */
const ARTIFACT_VERDICT_WORDS = Object.freeze({
  pass: ARTIFACT_STATUS_WORDS.pass,
  fail: ARTIFACT_STATUS_WORDS.fail,
  intended: { glyph: "✕", key: "artifacts.status.intended", word: "의도한 실패" },
  unknown: { glyph: "◌", key: "artifacts.status.unknown", word: "확인 안 됨" },
});
/* 탭. 맨 앞은 흐름(t-68458) — 지금 보는 프로젝트에서 무슨 일이 있었는지를 과업마다 한 줄로,
 * 지금 · 다음 발행 전 · 발행된 것의 묶음 셋에 세운다(shell-artifact-flow.js, 런타임이 원장과 git에서
 * 따로 답한다). 그다음은 과업별(t-36910 2단계) — 종류의 창고가 아니라 과업 하나로 읽는 탭이고,
 * 카드가 아니라 과업의 줄이 선다. 둘 다 `kinds`가 비었다. 그 뒤로 종류의 탭이 보고서 · 증거 ·
 * 페이지·문서 순으로 서고(지금 창의 전체 목록), 기타는 행이 있을 때만 선다. 흐름도 과업도 없는
 * 카탈로그는 그 탭들이 생기기 전처럼 열린다(`artifactFallbackTab`). `kinds`는 백엔드
 * `Filter.kinds`의 낱말이다. */
const ARTIFACT_TABS = Object.freeze([
  { tab: "flow", kinds: [], key: "artifacts.tab.flow", word: "흐름" },
  { tab: "tasks", kinds: [], key: "artifacts.tab.tasks", word: "과업별" },
  // 글이 얼굴인 탭: 그림이 없는 종류의 카드는 아이콘 얼굴 없이 글 세 줄로 선다(`plain`). 보고서와
  // 증거(스크린샷 포함)는 그림을 띄우지 못하니 얼굴이 빈 자리였다(t-43931).
  { tab: "reports", kinds: ["report"], key: "artifacts.kind.report", word: "보고서", plain: true },
  { tab: "evidence", kinds: ["screenshot", "evidence"], key: "artifacts.kind.evidence", word: "증거", plain: true },
  { tab: "pages", kinds: ["page", "document", "web"], key: "artifacts.tab.pages", word: "페이지·문서" },
  // 기타(내보내기 · 대화록)도 그림이 없는 종류라 글이 얼굴이다(2026-11-06) — 빈 얼굴에 아이콘 하나가 서던 것.
  { tab: "other", kinds: ["export", "transcript", "other"], key: "artifacts.kind.other", word: "기타", plain: true },
]);
/* 작업별 탭의 이름 — 카드가 아니라 작업의 줄이 서는 단 하나의 탭 — 과, 작업이 없는
 * 카탈로그가 서는 탭(늘 서 있는 탭이기도 하다). */
const ARTIFACT_TASKS_TAB = "tasks";
const ARTIFACT_PAGES_TAB = "pages";
/* 흐름의 탭(t-68458) — 아티팩트 탭이 처음 서는 보기이고, 수를 달지 않는다(첫 화면의 수는 묶음의 머리에만). */
const ARTIFACT_FLOW_TAB = "flow";
const ARTIFACT_TAB_OF_KIND = new Map(ARTIFACT_TABS.flatMap((row) => row.kinds.map((kind) => [kind, row.tab])));
/* 기간과 날의 무리는 한 표다: 무리는 새것부터 오늘 → 이번 주 → 이전이고,
 * 기간 고르개는 그중 앞의 둘까지 좁힌다. 이번 주는 달력의 주가 아니라
 * 오늘을 포함한 이레다 — 월요일 아침에 어제 것이 「이전」으로 가지 않게. */
const ARTIFACT_PERIODS = Object.freeze([
  { period: "today", key: "artifacts.period.today", word: "오늘" },
  { period: "week", key: "artifacts.period.week", word: "이번 주" },
  { period: "older", key: "artifacts.period.older", word: "이전" },
]);
const ARTIFACT_WEEK_DAYS = 7;
/* 머리의 고르개 셋 — 칸(`pick`)이 곧 `artifactFilter`의 이름이다. */
const ARTIFACT_PICKS = Object.freeze([
  { pick: "project", key: "artifacts.pick.project", word: "프로젝트" },
  { pick: "agent", key: "artifacts.pick.agent", word: "에이전트" },
  { pick: "period", key: "artifacts.pick.period", word: "기간" },
  // 작업 고르개는 `artifactFilter.origin`을 쓴다 — 카드의 작업 칩과 같은 거르개의 키보드 길이다.
  { pick: "task", key: "artifacts.pick.task", word: "작업" },
]);
const ARTIFACT_PICK_ALL = Object.freeze({ key: "artifacts.pick.all", word: "전체" });
/* 프로젝트 고르개의 「전체」를 고른 값 — 고르기 전(`null`)은 지금 보는 프로젝트다(`artifactPickedProject`). */
const ARTIFACT_ALL_PROJECTS = "*";
/* 프로젝트 띠의 「프로젝트 없음」을 고른 값(2026-11-10) — 어느 프로젝트도 워크트리도 말하지 않는 행들이다(스크래치
 * 폴더에서 발행한 페이지, 출처 없는 증거). 경로와 겹칠 수 없는 글자로 시작한다. */
const ARTIFACT_NO_PROJECT = ":none";
const ARTIFACT_NO_PROJECT_WORD = Object.freeze({ key: "artifacts.project.none", word: "프로젝트 없음" });
/* 검색 칸의 말 — 종류의 탭은 제목과 본문을, 흐름은 한 일과 과업을 찾는다(t-68458). */
const ARTIFACT_SEARCH = Object.freeze({ key: "artifacts.search", word: "제목·본문 검색 (Enter: 본문까지)" });
const ARTIFACT_FLOW_SEARCH = Object.freeze({ key: "artifacts.flow.search", word: "한 일 · 제목 · 과업 번호 검색" });
/* 작업 고르개의 「작업에 연결 안 된 것」 칸의 값 — 작업 id(`t-…`)와 겹칠 수 없는 글자로 시작한다. */
const ARTIFACT_TASK_UNLINKED = ":unlinked";
const ARTIFACT_TASK_UNLINKED_WORD = Object.freeze({ key: "artifacts.task.unlinked", word: "작업에 연결 안 된 것" });
/* ✕가 지우는 것의 이름 — 칩의 글이 빠진 뒤에도 ✕는 무엇을 지우는지 제 이름을 가진다(접근성 이름과 풍선). */
const ARTIFACT_CLEAR_WORDS = Object.freeze({
  task: { key: "artifacts.clearTask", word: "작업 거르기 지우기" },
  origin: { key: "artifacts.clearOrigin", word: "출처 필터 지우기" },
});
/* 목차가 서는 보고서의 머리말 수 — 하나뿐이면 목차가 말할 것이 없다. */
const ARTIFACT_OUTLINE_MIN_HEADS = 2;
/* 렌더 썸네일을 청하는 종류 — 백엔드 `ArtifactKind::renders_thumbnail`과 같은 둘. */
const ARTIFACT_THUMB_KINDS = new Set(["page", "web"]);
/* 카드에만 작은 그림을 청하는 종류(2026-11-06) — 백엔드 `ArtifactKind::renders_thumbnail`이 함께 그리는
 * 스크린샷. 그림은 글 카드의 오른쪽 위에 서고, 읽는 칸은 여전히 원본 미리보기를 읽는다. 원본(최대 4 MiB)을
 * 카드마다 들던 것이 t-54317의 까닭이었다 — 런타임이 줄인 그림은 페이지 썸네일과 같은 캐시 상한 안이다. */
const ARTIFACT_SMALL_THUMB_KINDS = new Set(["screenshot"]);
/* 자동화가 만든 것(Computer Use 기록)은 에이전트 대신 자동화의 이름이 만든 이로 선다. */
const ARTIFACT_AUTOMATION_WORDS = Object.freeze({
  "computer-use": { key: "computerUse.title", word: "Computer Use" },
});
/* 출처의 칸과 그 칸이 서랍에서 부르는 낱말. 순서는 서랍의 표 순서다. 낱말은
 * `{ key, word }`로 실려 `t`가 갈아입힌다 — 테마 픽커와 같은 문법. */
const ARTIFACT_ORIGIN_FIELDS = Object.freeze([
  { field: "agent", key: "artifacts.meta.agent", word: "에이전트" },
  { field: "model", key: "artifacts.meta.model", word: "모델" },
  { field: "run", key: "artifacts.meta.run", word: "런" },
  { field: "task", key: "artifacts.meta.task", word: "작업" },
  { field: "worker", key: "artifacts.meta.worker", word: "워커" },
  { field: "pane", key: "artifacts.meta.pane", word: "판" },
  { field: "worktree", key: "artifacts.meta.worktree", word: "워크트리" },
  { field: "automation", key: "artifacts.meta.automation", word: "자동화" },
  { field: "commit", key: "artifacts.meta.commit", word: "커밋" },
]);
/* 서랍의 표 머리 다섯 — 종류·크기·두 시각·경로 — 와 보존. */
const ARTIFACT_META_ROWS = Object.freeze([
  { field: "kind", key: "artifacts.meta.kind", word: "종류" },
  { field: "bytes", key: "artifacts.meta.bytes", word: "크기" },
  { field: "created", key: "artifacts.meta.created", word: "만든 때" },
  { field: "modified", key: "artifacts.meta.modified", word: "고친 때" },
  { field: "path", key: "artifacts.meta.path", word: "경로" },
]);
const ARTIFACT_META_RETENTION = Object.freeze({ field: "retention", key: "artifacts.meta.retention", word: "보존" });
/* 반영 상태의 한 줄 — 칩은 낱말만 말하고, 커밋과 시각은 여기와 칩의 풍선에 선다. */
const ARTIFACT_META_LANDING = Object.freeze({ field: "landing", key: "artifacts.meta.landing", word: "반영" });
/* 출처 링크 셋과 액션 넷 — 자리(`jump`/`action`)가 곧 데이터 속성이다. */
const ARTIFACT_JUMPS = Object.freeze([
  { jump: "card", key: "artifacts.jump.card", word: "카드", glyph: "kanban" },
  { jump: "task", key: "artifacts.jump.task", word: "작업", glyph: "tasks" },
  { jump: "worktree", key: "artifacts.jump.worktree", word: "워크트리", glyph: "branch" },
]);
const ARTIFACT_ACTIONS = Object.freeze([
  { action: "open", key: "artifacts.open", word: "열기", glyph: "external" },
  { action: "reveal", key: "artifacts.reveal", word: "Finder에서 보기", glyph: "folder-open" },
  { action: "copy", key: "artifacts.copyPath", word: "경로 복사", glyph: "copy" },
  { action: "delete", key: "artifacts.delete", word: "삭제", glyph: "trash" },
]);
// Dynamic data-i18n nodes start with the source words; applyLocale reads
// their keys after construction. Shared actions keep their existing row.
const ARTIFACT_LABELS = Object.freeze({
  fresh: { key: "artifacts.new", word: "새로 만들기" },
  blank: { key: "artifacts.blankDraft", word: "빈 초안" },
  blankHint: { key: "artifacts.newTip", word: "초안을 받을 에이전트를 고릅니다" },
  studio: { key: "artifacts.studio.eyebrow", word: "디자인 스튜디오" },
  versions: { key: "artifacts.strip.versions", word: "버전" },
  share: { key: "artifacts.strip.share", word: "공유" },
  reveal: ARTIFACT_ACTIONS.find((row) => row.action === "reveal"),
  annotate: { key: "artifacts.strip.annotate", word: "주석" },
  compare: { key: "artifacts.strip.compare", word: "나란히" },
  export: { key: "artifacts.strip.export", word: "내보내기" },
  more: { key: "artifacts.strip.more", word: "머리띠의 다른 행동" },
  // 읽는 칸(2026-11-06): 넓게 읽기 · 손잡이 · 목차 열 · 그림 자리 · 검색이 비운 화면.
  wide: { key: "artifacts.wide", word: "넓게 읽기", glyph: "panel" },
  copy: ARTIFACT_ACTIONS.find((row) => row.action === "copy"),
  grip: { key: "artifacts.grip", word: "읽는 칸 폭 — 끌어서 바꾸고, 두 번 눌러 되돌립니다" },
  outlineRail: { key: "artifacts.outline.rail", word: "이 보고서의 목차" },
  placeholder: { key: "artifacts.placeholder", word: "아직 그림이 없습니다 — 한 번 열면 그림이 생깁니다." },
  emptySearch: { key: "artifacts.emptySearch", word: "「{{query}}」와 맞는 것이 없습니다" },
  emptySearchHint: { key: "artifacts.emptySearchHint", word: "제목에서 찾았습니다. Enter를 누르면 본문까지 찾습니다." },
  emptySearchHintBody: { key: "artifacts.emptySearchHintBody", word: "제목과 본문에서 찾았습니다. 다른 말로 찾아 보세요." },
  clearSearch: { key: "artifacts.clearSearch", word: "검색 지우기" },
});

/* 읽는 칸의 사람 몫(2026-11-06): 손잡이로 끈 서랍의 폭(px — 없으면 판의 반)과 넓게 읽기. 이 창의 편의라
 * 브라우저 저장소에 두고, 못 읽으면 기본으로 선다. */
const ARTIFACT_READER_KEY = "zerocode.artifacts.reader.v1";
const artifactReader = readArtifactReader();

function readArtifactReader() {
  try {
    const held = JSON.parse(localStorage.getItem(ARTIFACT_READER_KEY) ?? "{}");
    return { width: Number.isFinite(held?.width) && held.width > 0 ? held.width : null, wide: held?.wide === true };
  } catch {
    return { width: null, wide: false };
  }
}

function keepArtifactReader() {
  try {
    localStorage.setItem(ARTIFACT_READER_KEY, JSON.stringify(artifactReader));
  } catch {
    // 편의일 뿐이다 — 저장소가 막혀도 이번 창에서는 그대로 선다.
  }
}

/* 카탈로그 — 백엔드가 마지막으로 답한 행들, id로. 이 맵 하나가 창이 아는 전부다. */
const artifactRows = new Map();
/* 필터·정렬을 지난 뒤의 id, 새것부터. 그리기는 이 배열만 읽는다. */
let artifactOrder = [];
/* `artifactOrder`를 날로 가른 무리 — `{ period, start, count }`, 새것부터. 정렬이
 * 이미 시각 순이라 무리는 늘 이어진 한 토막이다. */
let artifactGroups = [];
/* 고르개의 기본값: 프로젝트는 지금 보는 프로젝트(`project: null` — 창은 고른 프로젝트의 것만 보인다, 빌드 카드
 * 계획 §8), 에이전트·기간은 전체, 사라진 파일은 숨김. 탭은 흐름으로 서고, 흐름은 「전체」에서도 지금 보는
 * 프로젝트의 것이다(`artifactFlowProject`, t-68458). */
const artifactFilter = {
  query: "", tab: ARTIFACT_FLOW_TAB, origin: null, project: null, agent: null, period: "all", showMissing: false,
};
/* 사람이 탭을 골랐는가. 고르기 전에는, 페이지가 하나도 없는 카탈로그가 빈 탭이
 * 아니라 행이 있는 첫 탭으로 열린다. */
let artifactTabPicked = false;
/* 파일이 사라진 행 — 목록의 답(`missing`)이 말한 id. 창은 디스크에 묻지 않는다. */
const artifactMissing = new Set();
/* 지금 거르개로 탭마다 몇 행인가, 숨긴 사라진 행은 몇인가 — 머리가 읽는다. */
let artifactTabCounts = new Map();
let artifactMissingCount = 0;
/* 탭마다, 어느 작업에도 연결 안 된 행의 수 — 작업 거르개가 비운 탭이 빈 목록 대신 말한다. */
let artifactUnlinkedCounts = new Map();
/* 작업마다의 행 수(새 작업부터)와 작업마다의 보고서(새것부터) — 카탈로그의 답이 올 때 한 번
 * 세고, 머리의 작업 고르개와 서랍의 보고서 고르개가 읽는다. 그리기마다 세지 않는다. */
let artifactTaskChoices = [];
let artifactTaskReports = new Map();
/* 작업마다의 수를 다시 셀 때마다 오르는 수 — 머리의 작업 고르개는 이 수가 오른 때에만 제 칸을
 * 다시 짓는다(t-40649): 칸은 작업마다 하나라, 그리기마다 짓고 견주면 탭을 옮길 때마다 작업
 * 수만큼의 값을 낸다. */
let artifactTaskIndexGeneration = 0;
/* 프로젝트 고르개의 칸 — `{ value, label, roots }`. 창이 아는 프로젝트(뿌리와
 * 그 워크트리들)이거나, 창이 모르는 경로 하나다. */
let artifactProjects = [];
/* 프로젝트 띠의 수(2026-11-10) — 칸의 값 → 탭 → 그 프로젝트를 누르면 그 탭에 설 행의 수. 프로젝트만 빼고 지금
 * 거르개를 다 지난 수다. 창이 카탈로그를 다 들고 있으면 든 행에서 세고(`applyArtifactFilter`), 표 상한에 잘린
 * 창은 런타임이 곳마다 센 것(`artifactPlaces`, 목록의 `by_place`)을 제 프로젝트로 모은다. */
let artifactPlaceCounts = new Map();
let artifactPlaces = null;
/* 출처 하나가 띠의 어느 칸에 서는지의 기억 — 출처 객체 → `{ of: 그때의 칸 목록, value }`. 행은 다시 읽을 때마다
 * 새 객체라 기억도 함께 떠난다. */
const artifactPlaceMemo = new WeakMap();
/* 세컨드 브레인의 이음(2026-11-10) — 아티팩트 id → 그 아티팩트를 말하는 볼트의 지식 페이지들
 * (`{ page, title, path }`, 새것부터). 볼트의 wiki 페이지가 제 source나 본문에 그 id를 적은 것이고, 런타임이
 * 한 번에 답한다(`artifact_citations`). 볼트가 없으면 빈 맵이다. */
let artifactCitations = new Map();
/* 본문 검색이 골라 준 id — Enter로 한 번 묻고, 다음 글자에 지운다. */
let artifactBodyMatches = null;
let artifactSelectedId = null;
let artifactListing = {
  total: 0, truncated: false, retentionDays: 0, thumb: null, filtered: false, byKind: null, missingTotal: 0,
  missingByKind: null, unlinkedByKind: null,
};
let artifactError = null;
let artifactAskedAt = 0;
let artifactAsking = false;
/* 묻는 사이 거르개가 바뀌었다 — 답이 오면 한 번 더 묻는다(표 상한에 잘린 때만). */
let artifactAskAgain = false;
/* 표 상한에 잘린 창에 범위를 들고 온 도착 — `{ select }`. 든 행이 앞 탭의 것이라
 * 설 탭은 종류를 가리지 않은 답이 정한다(고른 행의 탭, 아니면 행이 있는 첫 탭). */
let artifactLanding = null;
/* 하네스가 세는 수 — 카드 노드가 몇 번 만들어졌는가. 풀이 제 일을 하면 첫 그림
 * 뒤로는 자라지 않는다. */
let artifactCardCreations = 0;
/* 판마다의 풀과 눈금. 판은 `docHost`가 리프마다 복제하므로 상태는 판에 붙는다. */
const artifactCardPools = new WeakMap();
const artifactTunings = new WeakMap();
/* 미리보기 — id → 답. 서랍과 썸네일이 나눠 쓰고, 개수 상한은 토큰이, 크기 상한은 본체
 * 캐시와 같은 표의 `preview_cache_bytes`(목록의 `thumb.cache_bytes`)가 정한다. */
const artifactPreviews = new Map();
const artifactPreviewAsks = new Map();
/* 렌더 썸네일(t-3233 §3) — id → data URL. 큐는 하나, 동시 1, 보이는 카드만,
 * 실패는 글리프로 물러나고 다시 청하지 않는다. 큐의 상한은 백엔드 표의
 * `thumb_queue_max`가 목록에 실어 보낸다 — 창이 제 숫자를 갖지 않는다. */
const artifactThumbs = new Map();
const artifactThumbFailed = new Set();
const artifactThumbQueue = [];
let artifactThumbBusy = false;
let artifactThumbActiveId = null;
/* 다시 쓴 페이지의 카드가 새 그림을 기다리며 입는 앞 그림과 그 시한(t-129552 고침 2 · 3) — id → `{ src, until }`. 그림과
 * 시한은 한 기록이다: 그 행의 그림 열쇠가 바뀐 것을 본 때 캐시에 있던 그 행의 그림(판 밖에서 온 것도 캐시에 든다)이고, 시한은
 * 그때부터 표의 `thumb.timeout_ms`까지다 — 숨은 판이 페이지가 뜨기를 기다리는 상한이고, 그 뒤면 그 그림은 글리프다. 새
 * 그림이 오기 전에 열쇠가 또 바뀌어도 늘지 않는다. 시한이 지나거나, 그리지 못하거나, 새 그림이 오거나, 행이 목록에서 빠지면
 * 지운다. 표가 시한을 말하지 않으면 앞 그림을 들지 않는다 — 창은 제 숫자가 없다. 카드 노드는 그림을 들지 않는다: 노드에
 * 남은 첫 그림이 새 시한에 다시 섰다(Codex 재확인 t-129729). 무엇을 보일지는 `artifactCardThumb`가 이 기록과 캐시로 정한다. */
const artifactThumbHeld = new Map();

function artifactThumbnailKey(row) {
  return row ? JSON.stringify([row.kind, row.path, row.url, row.modified_ms, row.bytes, row.version]) : null;
}
/* 출처별 수 — 카드·인스펙터·워크트리 행의 칩이 읽는다. `null`은 아직 모른다. */
let artifactCounts = null;
let artifactCountsAsking = false;
let artifactSearchTimer = 0;

function artifactTuning(view) {
  const held = artifactTunings.get(view);
  if (held) return held;
  const style = getComputedStyle(view);
  const read = (name, fallback) => {
    const value = parseFloat(style.getPropertyValue(name));
    return Number.isFinite(value) ? value : fallback;
  };
  const tuning = {
    cardMin: read(ARTIFACT_TOKENS.cardMin, 220),
    cardHeight: read(ARTIFACT_TOKENS.cardHeight, 150),
    faceRatio: read(ARTIFACT_TOKENS.faceRatio, 1),
    gap: read(ARTIFACT_TOKENS.gap, 12),
    overscan: read(ARTIFACT_TOKENS.overscan, 1),
    drawerMin: read(ARTIFACT_TOKENS.drawerMin, 320),
    tierWide: read(ARTIFACT_TOKENS.tierWide, 900),
    tierCompact: read(ARTIFACT_TOKENS.tierCompact, 560),
    thumbCache: read(ARTIFACT_TOKENS.thumbCache, 120),
    searchDebounce: read(ARTIFACT_TOKENS.searchDebounce, 120),
    groupHead: read(ARTIFACT_TOKENS.groupHead, 28),
    cardPlainHeight: read(ARTIFACT_TOKENS.cardPlainHeight, 140),
    outlineScreens: read(ARTIFACT_TOKENS.outlineScreens, 2),
    outlineOffset: read(ARTIFACT_TOKENS.outlineOffset, 84),
    outlineLongChars: read(ARTIFACT_TOKENS.outlineLongChars, 2500),
    taskRow: read(ARTIFACT_TOKENS.taskRow, 96),
    tierRail: read(ARTIFACT_TOKENS.tierRail, 1100),
    listMin: read(ARTIFACT_TOKENS.listMin, 240),
    gripStep: read(ARTIFACT_TOKENS.gripStep, 24),
    readerFirstBlocks: read(ARTIFACT_TOKENS.readerFirstBlocks, 80),
    readerBatchBlocks: read(ARTIFACT_TOKENS.readerBatchBlocks, 80),
    readerTextSlice: read(ARTIFACT_TOKENS.readerTextSlice, 65536),
  };
  artifactTunings.set(view, tuning);
  return tuning;
}

/* 보이는 아티팩트 판 — 하네스와 점프가 같은 문으로 찾는다. */
function artifactsView() {
  return [...document.querySelectorAll(".artifacts-view")].find((one) => !one.hidden) ?? null;
}

function artifactsTab() {
  return tabs.find((held) => held.kind === ARTIFACTS_TAB.kind) ?? null;
}

/* 판의 에이전트가 바뀌었다(hook:agent·명부 재적재·워커 도착·판 닫힘): 스튜디오의
 * 「초안을 받을 에이전트」는 그 판들의 목록이라, 서 있는 아티팩트 판만 다시 그린다.
 * 문은 `flushAgentPaint`의 cards 표면 하나다 — 그 표면이 곧 「어느 에이전트가
 * 어느 판에 앉았는가」의 그림이고, 여기에 둘째 리스너를 매지 않는다. */
function noteArtifactSeats() {
  const tab = artifactsTab();
  if (!tab || !stillShowing(tab)) return;
  const view = docHost(tab.pane, ARTIFACTS_TAB.kind);
  if (view?._artifactsWired) paintArtifactStudio(view);
}

/* 문을 여는 두 손. 사이드바(`fresh`)는 「보겠다」는 청이라 다시 읽고, 칩과
 * 링크는 이미 손에 든 행을 다른 각도로 보는 것이라 묻지 않는다. 범위를 들고
 * 온 도착은 그 범위가 말하는 것을 보여야 한다: 고르개는 전체로 돌아가고, 탭은
 * 고른 행의 탭이거나 그 범위에 행이 있는 첫 탭이다 — 워크트리 칩의 「아티팩트
 * 6」이 페이지 탭의 빈 판으로 열리지 않게. */
function openArtifacts({ origin, select = null, fresh = false } = {}) {
  // 드러내 달라던 카드는 그 고름의 몸짓에 매인 것이다 — 탭을 새로 여는 것은 다른 몸짓이라, 앞선
  // 고름의 드러내기가 새 판의 첫 크기 변화에 격자를 끌고 가지 않게 지운다.
  artifactRevealPending = null;
  if (origin !== undefined) artifactFilter.origin = origin;
  if (select) artifactSelectedId = select;
  if (fresh) artifactAskedAt = 0;
  // 사이드바의 「새 N」을 보고 온 걸음이다(2026-11-10): 그 새 페이지들이 바로 보이게 페이지 · 문서의 탭과 「전체」로
  // 연다 — 흐름의 탭이나 다른 프로젝트의 거르개 뒤에 가려 두지 않는다.
  if (fresh && !origin && !select && artifactUnseen.size > 0) {
    artifactFilter.tab = ARTIFACT_PAGES_TAB;
    artifactFilter.project = ARTIFACT_ALL_PROJECTS;
    artifactTabPicked = true;
  }
  if (origin || select) {
    // 드러내 달라던 행은 어느 프로젝트의 것이든 서야 한다 — 「전체」로 연다.
    artifactFilter.project = ARTIFACT_ALL_PROJECTS;
    artifactFilter.agent = null;
    artifactFilter.period = "all";
    const row = select ? artifactRows.get(select) : null;
    if (row && artifactMissing.has(row.id)) artifactFilter.showMissing = true;
    artifactFilter.tab = row ? artifactTabOf(row) : artifactFirstTabWithRows() ?? artifactFilter.tab;
  }
  if (artifactListing.filtered && (origin || select)) {
    artifactLanding = { select };
    void refreshArtifacts();
  }
  applyArtifactFilter();
  openTab({ ...ARTIFACTS_TAB });
}

function releaseArtifactsView(tab) {
  const view = groups.get(tab.pane)?.artifactsView;
  if (!view) return;
  const pool = artifactCardPools.get(view);
  if (pool) {
    for (const node of pool.nodes) node.remove();
    artifactCardPools.delete(view);
  }
  for (const card of view.querySelectorAll(".artifact-card")) card.remove();
}

/* 무대가 이 탭을 드러낼 때 지나는 문. 카탈로그는 처음 열 때와 사이드바가 다시
 * 청할 때, 그리고 `artifacts:changed`가 울릴 때만 다시 묻는다. */
function paintArtifactsStage(tab) {
  // 배치 도중에는 아직 선택을 복원하지 않아 마지막에 넣은 탭이 잠시 보인다.
  if (restoringStage) return;
  if (artifactAskedAt === 0) void refreshArtifacts();
  return paintArtifactsView(tab);
}

/* 백엔드에 건넬 거르개. 창이 카탈로그를 다 들고 있으면 빈 거르개 하나로 묻고
 * 거르기는 창 안에서 한다(전환마다 묻지 않는다). 표 상한이 답을 잘랐으면 창이
 * 든 행은 전부가 아니다 — 그때는 탭·프로젝트·에이전트·기간·사라진 파일을
 * 런타임이 거르고 세어야, 상한 너머의 행이 거르개에 가려지지 않는다. 검색어는
 * 창의 것으로 남는다(본문은 Enter가 따로 묻는다). */
function artifactQuery() {
  // 파일이 사라진 행은 「보기」를 누르기 전에는 싣고 오지 않는다(t-36910): 실측 카탈로그의
  // 37%가 그런 행이었다. 몇 행을 숨겼는지는 답의 `missing_by_kind`가 종류별로 말한다.
  if (!artifactListing.filtered) return artifactFilter.showMissing ? {} : { present: true };
  const kinds = artifactLanding && !artifactLanding.narrowed ? [] : artifactTabRow(artifactFilter.tab).kinds;
  // 잘린 창은 다른 프로젝트의 행을 들고 있지 않다 — 프로젝트 띠의 수는 런타임이 곳마다 세어 준다.
  const query = { kinds, present: artifactFilter.showMissing ? null : true, tally_places: true, ...artifactScopeQuery() };
  const origin = artifactFilter.origin;
  // 「작업에 연결 안 된 것」은 빈 작업 이름이 아니라 제 칸으로 묻는다.
  if (origin?.field === "task" && origin.value === "") query.task_linked = false;
  else if (origin?.field === "task") query.task = origin.value;
  return query;
}

/* 거르개 가운데 행의 목록과 작업의 목록이 함께 쓰는 부분 — 프로젝트 · 에이전트 · 기간, 그리고
 * 작업이 아닌 출처(런 · 워커 · 워크트리 · 자동화). 작업의 거르개는 행의 목록만의 것이다: 작업의
 * 목록은 작업을 거르지 않고 고른다. */
function artifactScopeQuery() {
  const query = {};
  const project = artifactPickedProject();
  // 「프로젝트 없음」은 뿌리로 물을 수 없다 — 곳을 말하지 않는 행을 제 칸으로 묻는다.
  if (project?.none) query.placed = false;
  else if (project) query.roots = project.roots;
  if (artifactFilter.agent) query.agent = artifactFilter.agent;
  const since = artifactSinceMs(artifactFilter.period);
  if (since !== null) query.since_ms = since;
  const origin = artifactFilter.origin;
  if (origin && ["run", "worker", "worktree", "automation"].includes(origin.field)) query[origin.field] = origin.value;
  return query;
}

async function refreshArtifacts() {
  // 요청할 때 표시를 지운다. 다시 그려도 같은 요청을 더하지 않고,
  // 이전 응답이 아직 보이지 않는 복원 탭의 새 요청을 지우지도 않는다.
  artifactAskedAt = Date.now();
  if (artifactAsking) {
    artifactAskAgain = true;
    return;
  }
  artifactAsking = true;
  // 도착의 답은 그 도착을 싣고 물은 답뿐이다 — 이미 날아가던 답이 정하지 않는다.
  const landing = artifactLanding;
  // 선 탭에 아직 설 것이 없으면(처음 읽기) 그 탭이 설 답 — 행과 작업의 줄, 흐름의 탭이면 흐름 — 이 오는 대로 그린다.
  // 그 탭이 읽지 않는 인용과 흐름은 기다리지 않고, 그림 뒤에 오면 제가 그리는 자리만 다시 그린다. 이미 선 화면은
  // 답을 다 모아 한 번 그린다.
  const early = !landing && artifactTabIsEmpty();
  let painted = false;
  const standing = () => {
    const tab = painted ? artifactsTab() : null;
    const view = tab && stillShowing(tab) ? docHost(tab.pane, ARTIFACTS_TAB.kind) : null;
    return view?._artifactsWired ? view : null;
  };
  let late = null;
  try {
    let filter = artifactQuery();
    // 작업의 줄과 흐름은 행과 함께 묻는다 — 어느 탭으로 설지는 셋의 답이 정한다.
    const tasksAsked = askArtifactTasks();
    const flowAsked = askArtifactFlow().then((flow) => {
      const view = noteArtifactFlow(flow) ? standing() : null;
      if (view) paintArtifactFlowAll(view);
    });
    // 볼트의 인용은 카탈로그와 함께 읽는다 — 못 읽으면 칩과 목록이 서지 않을 뿐이다.
    const citedAsked = invoke("artifact_citations").catch(() => null).then((cited) => {
      artifactCitations = new Map(Object.entries(cited && typeof cited === "object" ? cited : {})
        .filter(([, pages]) => Array.isArray(pages) && pages.length > 0));
      const view = standing();
      if (!view) return;
      paintArtifactCards(view);
      paintArtifactDrawer(view);
    });
    // 남은 둘을 적다 실패하면 그 말 — 목록의 실패처럼 화면의 오류가 된다.
    late = Promise.all([flowAsked, citedAsked]).then(() => null, (error) => String(error));
    let answer = await invoke("artifacts_list", { filter });
    // 잘렸다는 것을 처음 안 답은 전부의 답이었다 — 거르개를 실어 한 번 더 묻고,
    // 이 창은 그 뒤로 거르개가 바뀔 때마다 묻는다.
    if (answer?.truncated === true && !artifactListing.filtered) {
      artifactListing.filtered = true;
      filter = artifactQuery();
      answer = await invoke("artifacts_list", { filter });
    }
    // 바뀌지 않은 행은 앞서 든 객체를 그대로 둔다(t-134792): 카드와 서랍은 행 객체가 같으면 다시 입지 않고, 출처마다의 칸
    // (`artifactPlaceMemo`)도 그대로 맞는다. 다시 읽을 때마다 새 객체를 들면, 아무것도 바뀌지 않은 artifacts:changed에도 보이는
    // 카드를 모두 다시 입혔다. 파일이 사라졌는지는 행 밖의 말(`missing`)이라 그것이 바뀐 행은 새 객체로 든다.
    const vanished = new Set(answer?.missing ?? []);
    const incoming = new Map();
    for (const row of answer?.rows ?? []) {
      const held = artifactRows.get(row.id);
      const same = held !== undefined && artifactMissing.has(row.id) === vanished.has(row.id) && sameArtifactValue(held, row);
      incoming.set(row.id, same ? held : row);
    }
    for (const [id, previous] of artifactRows) {
      if (incoming.get(id) === previous) continue;
      if (artifactThumbnailKey(previous) === artifactThumbnailKey(incoming.get(id))) continue;
      // 그린 그림이 있던 카드는 새 그림을 기다리는 동안 그 그림을 표의 시한까지 입는다(t-129552 고침 2 · 3).
      const drawn = artifactThumbs.get(id);
      if (!incoming.has(id)) artifactThumbHeld.delete(id);
      else if (drawn !== undefined) holdArtifactThumb(id, drawn, answer?.thumb?.timeout_ms);
      artifactThumbs.delete(id);
      artifactThumbFailed.delete(id);
      artifactPreviews.delete(id);
      // The page's shot key goes with its picture: a card that leaves the list
      // and comes back with the same key would otherwise read as 「being shot」
      // with no picture, and stay a glyph (v1.1.128 review t-97710 P2).
      artifactSeenShots.delete(id);
    }
    artifactRows.clear();
    for (const [id, row] of incoming) artifactRows.set(id, row);
    artifactMissing.clear();
    for (const id of answer?.missing ?? []) artifactMissing.add(id);
    const filtered = artifactListing.filtered;
    artifactListing = {
      total: answer?.total ?? artifactRows.size,
      truncated: answer?.truncated === true,
      retentionDays: answer?.retention_days ?? 0,
      thumb: answer?.thumb ?? null,
      filtered,
      byKind: filtered ? answer?.by_kind ?? {} : null,
      missingTotal: answer?.missing_total ?? artifactMissing.size,
      missingByKind: answer?.missing_by_kind ?? null,
      unlinkedByKind: filtered ? answer?.unlinked_by_kind ?? {} : null,
    };
    artifactPlaces = filtered && Array.isArray(answer?.by_place) ? answer.by_place : null;
    indexArtifactTasks();
    forgetArtifactBundles();
    noteArtifactTasks(await tasksAsked);
    // 흐름의 탭은 흐름이 설 답이다. 이미 선 화면은 남은 답까지 다 모은 뒤에 그린다.
    if (early && artifactFilter.tab === ARTIFACT_FLOW_TAB) await flowAsked;
    artifactError = early ? null : await late;
  } catch (error) {
    artifactError = String(error);
  }
  artifactBodyMatches = null;
  if (artifactSelectedId && !artifactRows.has(artifactSelectedId)
      && artifactLanding?.select !== artifactSelectedId) artifactSelectedId = null;
  artifactProjects = artifactProjectChoices();
  if (landing && landing === artifactLanding && !landing.narrowed) {
    const row = landing.select ? artifactRows.get(landing.select) : null;
    landing.narrowed = true;
    applyArtifactFilter();
    const first = ARTIFACT_TABS.find((one) => (artifactTabCounts.get(one.tab) ?? 0) > 0);
    artifactFilter.tab = row ? artifactTabOf(row) : first?.tab ?? artifactFilter.tab;
    // 이 답은 종류를 가리지 않은 것이었다 — 선 탭의 행으로 한 번 더 묻는다.
    artifactAskAgain = true;
  } else if (landing && landing === artifactLanding) {
    artifactLanding = null;
  }
  applyArtifactFilter();
  const unnarrowed = !artifactFilter.origin && !artifactFilter.project && !artifactFilter.agent
    && artifactFilter.period === "all" && artifactFilter.query.trim() === "";
  if (!artifactTabPicked && unnarrowed && artifactTabIsEmpty()) {
    const first = artifactFallbackTab();
    if (first && first.tab !== artifactFilter.tab) {
      artifactFilter.tab = first.tab;
      applyArtifactFilter();
      // 표 상한에 잘린 창이 든 행은 앞 탭의 것이었다 — 새 탭으로 한 번 더 묻는다.
      if (artifactListing.filtered) artifactAskAgain = true;
    }
  }
  // 선 탭이 아직 비었으면 남은 답까지 모은 뒤에 그린다 — 빈 화면을 먼저 한 번 그리지 않는다. 묻는 동안은 남은 답이
  // 다 올 때까지다: 그 사이의 다시 읽기 청은 그 뒤에 한 번 묻는다. 그림 뒤에 남은 답을 적다 실패했으면 그 말을 그린다.
  try {
    if (artifactError === null && artifactTabIsEmpty()) artifactError = await late;
    void paintArtifactsView();
    painted = true;
    const failed = await late;
    if (failed !== null && artifactError === null) {
      artifactError = failed;
      void paintArtifactsView();
    }
  } finally {
    artifactAsking = false;
  }
  if (artifactAskAgain) {
    artifactAskAgain = false;
    void refreshArtifacts();
  }
}

/* 목록이 답한 값 둘이 같은가 — JSON에서 온 값(글 · 수 · 참거짓 · null · 배열 · 객체)의 깊은 비교. */
function sameArtifactValue(a, b) {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((one, at) => sameArtifactValue(one, b[at]));
  }
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => Object.hasOwn(b, key) && sameArtifactValue(a[key], b[key]));
}

/* 선 탭에 설 것이 하나도 없는가 — 흐름은 제 줄과 기록을, 과업별 탭은 줄을, 나머지는 카드를 센다. */
function artifactTabIsEmpty() {
  if (artifactFilter.tab === ARTIFACT_FLOW_TAB) return artifactFlowIsEmpty();
  return artifactFilter.tab === ARTIFACT_TASKS_TAB ? artifactTaskLines.length === 0 : artifactOrder.length === 0;
}

/* 과업 하나를 읽는 칸에 세우는 탭인가 — 과업별, 그리고 흐름(칩이 그 과업의 묶음을 연다). */
function artifactTabReadsTask(tab = artifactFilter.tab) {
  return tab === ARTIFACT_TASKS_TAB || tab === ARTIFACT_FLOW_TAB;
}

/* 사람이 고르기 전의 탭이 비었을 때 설 탭. 작업이 하나도 없는 카탈로그는 작업별 탭이 생기기
 * 전처럼 선다: 페이지·문서가 있으면 그 탭, 없으면 행이 있는 첫 탭, 아무 행도 없으면 페이지·문서의
 * 빈 화면. 종류의 탭이 비었을 때는 행이 있는 첫 탭이다. */
function artifactFallbackTab() {
  const has = (row) => (artifactTabCounts.get(row.tab) ?? 0) > 0;
  const pages = artifactTabRow(ARTIFACT_PAGES_TAB);
  // 답한 흐름은 비어도 제자리에 남는다 — 그 프로젝트에 무엇이 없고 무엇이 쌓일지 제 말로 한다(시안의
  // 빈 프로젝트). 답이 없으면(흐름을 모르는 런타임 · 창이 아는 프로젝트가 없다) 행이 있는 탭으로 간다.
  if (artifactFilter.tab === ARTIFACT_FLOW_TAB) return artifactFlowAnswer ? null : [pages, ...ARTIFACT_TABS].find(has) ?? null;
  if (artifactFilter.tab !== ARTIFACT_TASKS_TAB) return ARTIFACT_TABS.find(has) ?? null;
  return [pages, ...ARTIFACT_TABS].find(has) ?? pages;
}

/* 거르개가 바뀌었다. 창이 카탈로그를 다 들고 있으면 거르기만 하고, 표 상한에
 * 잘린 창이면 런타임에 다시 묻는다 — 그 답이 오면 그림이 따라온다. 작업의 줄은 런타임이
 * 세므로 늘 다시 묻는다(탭의 수가 거르개를 따라가야 한다). */
function changeArtifactFilter(view) {
  // 흐름을 떠나면 흐름의 읽기가, 과업을 읽는 탭을 떠나면 읽는 칸의 과업도 닫힌다 — 다른 탭의 서랍은
  // 고른 카드의 것이다.
  if (artifactFilter.tab !== ARTIFACT_FLOW_TAB) closeArtifactFlowReading();
  if (!artifactTabReadsTask() && artifactTaskOpen !== null) closeArtifactTask();
  applyArtifactFilter();
  view.querySelector(".artifacts-grid").scrollTop = 0;
  paintArtifactCards(view);
  paintArtifactHead(view);
  paintArtifactTasks(view);
  paintArtifactFlow(view);
  paintArtifactDrawer(view);
  if (artifactListing.filtered) void refreshArtifacts();
  else void refreshArtifactTasks(view);
  // 흐름은 프로젝트 하나의 것이다 — 그 물음이 달라졌으면(프로젝트를 바꿨다) 다시 묻는다.
  if (JSON.stringify(artifactFlowAsk()) !== artifactFlowAskedFor) void refreshArtifactFlow(view);
}

/* 출처별 수 — 원장이 움직일 때와 카탈로그가 움직일 때 다시 읽는다. 폴러가 아니다. */
async function refreshArtifactCounts() {
  if (artifactCountsAsking) return;
  artifactCountsAsking = true;
  let next = null;
  try {
    next = await invoke("artifact_counts");
  } catch {
    next = null;
  } finally {
    artifactCountsAsking = false;
  }
  // Only a change repaints: the ledger beats often, the counts move rarely,
  // and a repaint of every card and row for an unchanged number is the cost
  // this window keeps out of its beats.
  if (
    next &&
    artifactCounts &&
    next.revision !== undefined &&
    next.revision === artifactCounts.revision
  ) {
    return;
  }
  if (JSON.stringify(next) === JSON.stringify(artifactCounts)) return;
  artifactCounts = next;
  scheduleAgentPaint(["cards", "board"]);
  paintArtifactChipsInSidebar();
}

/* 한 출처의 수 — 칩이 묻는 유일한 물음. */
function artifactCountFor(field, value) {
  if (!artifactCounts || !value) return 0;
  const table = {
    worker: artifactCounts.by_worker,
    task: artifactCounts.by_task,
    run: artifactCounts.by_run,
    worktree: artifactCounts.by_worktree,
    automation: artifactCounts.by_automation,
  }[field];
  return table?.[value] ?? 0;
}

function formatCompactArtifactCount(count) {
  if (count < 1000) return String(count);
  const k = count / 1000;
  return `${(k < 10 ? k.toFixed(1) : k.toFixed(0)).replace(/\.0$/, "")}k`;
}

function artifactChipWords(className, count) {
  return className === "wt-artifacts"
    ? formatCompactArtifactCount(count)
    : t("artifacts.chip", "아티팩트 {{n}}", { n: count });
}

/* 「아티팩트 N」 칩 — 카드·인스펙터·워크트리 행이 같은 조립기로 짓는다. 누르면
 * 그 출처로 걸러진 아티팩트 뷰가 열린다; 묻지 않는다. */
function artifactChipNode(className, field, value, label) {
  const count = artifactCountFor(field, value);
  if (count === 0) return null;
  const chip = document.createElement("button");
  chip.type = "button";
  chip.className = `artifact-chip ${className}`;
  chip.dataset.count = String(count);
  chip.innerHTML = icon("archive");
  const words = document.createElement("span");
  words.textContent = artifactChipWords(className, count);
  chip.appendChild(words);
  chip.dataset.tip = t("artifacts.chipTip", "{{name}}의 아티팩트 {{n}}개 보기", { name: label, n: count });
  chip.setAttribute("aria-label", chip.dataset.tip);
  chip.addEventListener("click", (event) => {
    event.stopPropagation();
    event.preventDefault();
    leavePagesForStage();
    openArtifacts({ origin: { field, value, label } });
  });
  return chip;
}

/* 사이드바의 워크트리 행은 제 그리기 주기가 따로 있다(`makeWorktreeNode`); 수가
 * 도착하면 서 있는 행의 칩만 제자리에서 고친다. */
function paintArtifactChipsInSidebar() {
  for (const row of document.querySelectorAll(".wt-row[data-worktree-path]")) {
    const path = row.dataset.worktreePath;
    const count = artifactCountFor("worktree", path);
    const held = row.querySelector(".wt-artifacts");
    if (count === 0) {
      if (held) held.remove();
      continue;
    }
    const label = basename(path);
    if (held) {
      if (held.dataset.count === String(count)) continue;
      held.dataset.count = String(count);
      const words = held.querySelector("span");
      if (words) words.textContent = artifactChipWords("wt-artifacts", count);
      held.dataset.tip = t("artifacts.chipTip", "{{name}}의 아티팩트 {{n}}개 보기", { name: label, n: count });
      held.setAttribute("aria-label", held.dataset.tip);
      continue;
    }
    const chip = artifactChipNode("wt-artifacts", "worktree", path, label);
    if (chip) row.insertBefore(chip, row.querySelector(".wt-ports"));
  }
}

/* ---- 작업으로 읽기 (t-36910) ------------------------------------------- */

/* 작업마다의 수와 작업마다의 보고서를 한 번 센다 — 카탈로그의 답이 왔을 때와 행을 지웠을 때.
 * 사라진 파일의 행은 세지 않는다: 숨긴 행이 고르개의 수를 부풀리지 않게. */
function indexArtifactTasks() {
  const seats = new Map();
  const reports = new Map();
  for (const row of artifactRows.values()) {
    const task = row.origin?.task;
    if (!task || artifactMissing.has(row.id)) continue;
    const seat = seats.get(task) ?? { task, n: 0, newest: 0 };
    seat.n += 1;
    if (row.modified_ms > seat.newest) seat.newest = row.modified_ms;
    seats.set(task, seat);
    if (row.kind !== "report") continue;
    const held = reports.get(task) ?? [];
    held.push(row);
    reports.set(task, held);
  }
  for (const held of reports.values()) held.sort((a, b) => (b.modified_ms - a.modified_ms) || (a.id < b.id ? -1 : 1));
  artifactTaskChoices = [...seats.values()].sort((a, b) => (b.newest - a.newest) || (a.task < b.task ? -1 : 1));
  artifactTaskReports = reports;
  artifactTaskIndexGeneration += 1;
}

/* 한 행이 무엇인지 한 낱말로 — 보고서는 하위 종류, 나머지는 종류. */
function artifactKindWord(row) {
  const held = row.kind === "report"
    ? ARTIFACT_SUBTYPE_WORDS[row.subtype] ?? ARTIFACT_SUBTYPE_WORDS.report
    : ARTIFACT_KIND_WORDS[row.kind] ?? ARTIFACT_KIND_WORDS.other;
  return t(held.key, held.word);
}

/* 수 한 낱말 — 로케일의 자릿수 구분으로(2,446). */
function artifactCountWord(n) {
  return artifactFormatters().count.format(Number(n));
}

/* 작업 거르개의 값 하나: 그 작업, 어느 작업에도 연결 안 된 행, 또는 거르지 않음. */
function artifactTaskOrigin(value) {
  if (!value) return null;
  if (value === ARTIFACT_TASK_UNLINKED) {
    return { field: "task", value: "", label: t(ARTIFACT_TASK_UNLINKED_WORD.key, ARTIFACT_TASK_UNLINKED_WORD.word) };
  }
  return { field: "task", value, label: value };
}

/* 카드의 작업 칩·서랍의 작업 칩·머리의 작업 고르개·빈 탭의 「보기」가 지나는 한 문. 탭은
 * 옮기지 않는다 — 그 작업의 것이 없는 탭은 무엇이 연결 안 됐는지를 말한다. */
function filterArtifactsByTask(view, value) {
  artifactFilter.origin = artifactTaskOrigin(value);
  changeArtifactFilter(view);
}

/* 한 행의 반영 상태 — 사이드바의 칩이 읽는 값을 같은 함수로(`worktreeLandingSayFor`). 창이
 * 그 작업 폴더를 들고 있으면 그것이 답하고, 폴더가 없어졌으면 행이 적은 커밋으로 묻는다
 * (`artifactLandingSayOf`). 둘 다 없으면 아무 말도 하지 않는다. */
function artifactLandingSay(row) {
  return artifactLandingSayOf(row.origin);
}

/* 반영 칩 하나의 옷 — 낱말만(`head`), 커밋과 시각은 풍선에. 바뀐 것만 쓴다. */
function dressArtifactLanding(chip, say) {
  writeTextContent(chip, say?.head ?? "");
  writeHidden(chip, !say);
  if (!say) return;
  if (chip.dataset.landing !== say.tone) chip.dataset.landing = say.tone;
  // 칩의 말이 말줄임으로 줄면 온전한 말은 칩의 글과 풍선의 첫 줄에 있다(t-43931). 칩은 역할 없는 글 상자라 aria-label을 달지 않는다.
  const whole = say.head ?? "";
  const tip = [whole, say.tip].filter(Boolean).join("\n");
  if (chip.dataset.tip !== tip) chip.dataset.tip = tip;
}

/* 작업 칩 하나의 옷 — 카드와 서랍이 같은 옷을 입는다. 풍선의 첫 줄은 그 작업의 이름이다:
 * 제목이 보고서의 제 머리말이 된 뒤로, 작업이 무엇이었는지는 여기와 세부 정보가 말한다. */
function dressArtifactTaskChip(chip, row) {
  const task = row.origin?.task ?? "";
  writeTextContent(chip, task);
  writeHidden(chip, task === "");
  writeAttribute(chip, "data-task", task);
  writeAttribute(chip, "data-tip", task === ""
    ? ""
    : [row.origin?.work_summary ?? "", t("artifacts.task.filterTip", "{{task}} 작업으로 거르기", { task })].filter(Boolean).join("\n"));
}

/* 워크트리 목록을 다시 읽었다. 반영 상태가 실제로 움직였을 때만(행을 움직이는 부분의 서명이
 * 달라졌을 때만) 서 있는 아티팩트 판의 칩을 다시 입힌다 — 목록은 주기적으로 다시 읽히고,
 * 같은 답에 다시 그리는 일은 하지 않는다. */
let artifactLandingStamp = "";
/* 반영의 답이 움직일 때마다 오르는 수. 카드는 반영 칩을 마지막으로 입은 때의 수를 기억하고,
 * 같으면 다시 입지 않는다 — 스크롤마다 풍선의 글을 다시 짓지 않는다. */
let artifactLandingGeneration = 0;

function noteArtifactLandings() {
  let stamp = "";
  for (const [path, landing] of worktreeLandings) stamp += `${path}=${landingShape(landing)};`;
  if (stamp === artifactLandingStamp) return;
  artifactLandingStamp = stamp;
  noteArtifactLandingMoved();
}

/* 반영의 답이 움직였다(작업 폴더의 것이든 커밋의 것이든): 서 있는 판의 칩만 다시 입힌다. */
function noteArtifactLandingMoved() {
  artifactLandingGeneration += 1;
  const tab = artifactsTab();
  if (!tab || !stillShowing(tab)) return;
  const view = docHost(tab.pane, ARTIFACTS_TAB.kind);
  if (!view?._artifactsWired) return;
  paintArtifactCards(view);
  paintArtifactTaskRows(view);
  paintArtifactDrawer(view);
}

/* select 하나의 칸을 채운다 — 값이 바뀐 때만 노드를 갈고, 고른 값은 늘 맞춘다. */
function fillArtifactSelect(select, wanted, value) {
  const same = select.options.length === wanted.length
    && wanted.every(([key, label], at) => select.options[at].value === key && select.options[at].textContent === label);
  if (!same) {
    select.replaceChildren(...wanted.map(([key, label]) => {
      const option = document.createElement("option");
      option.value = key;
      option.textContent = label;
      return option;
    }));
  }
  select.value = value ?? "";
}

/* 머리의 작업 고르개의 칸 — 「작업에 연결 안 된 것」과, 새 작업부터 작업마다 그 행의 수.
 * 지금 거르는 작업이 든 행에 없으면(다른 화면에서 들고 온 작업) 그 이름으로 한 칸 선다. */
function artifactTaskOptions() {
  const options = [[ARTIFACT_TASK_UNLINKED, t(ARTIFACT_TASK_UNLINKED_WORD.key, ARTIFACT_TASK_UNLINKED_WORD.word)]];
  for (const seat of artifactTaskChoices) options.push([seat.task, `${seat.task} · ${artifactCountWord(seat.n)}`]);
  const origin = artifactFilter.origin;
  if (origin?.field === "task" && origin.value !== "" && !artifactTaskChoices.some((seat) => seat.task === origin.value)) {
    options.push([origin.value, origin.value]);
  }
  return options;
}

/* 한 작업의 보고서들에서 워커마다 몇 번째 시도인가 — 그 워커의 첫 보고서가 이른 순서. */
function artifactAttemptOrdinals(reports) {
  const first = new Map();
  for (const row of reports) {
    const worker = row.origin?.worker ?? row.id;
    const at = first.get(worker);
    if (at === undefined || row.modified_ms < at) first.set(worker, row.modified_ms);
  }
  return new Map([...first].sort((a, b) => a[1] - b[1]).map(([worker], at) => [worker, at + 1]));
}

/* 서랍 머리의 「이 작업의 보고서」 고르개 — 새것부터, 맨 위가 최종 보고. 한 편뿐이면 서지 않는다. */
function paintArtifactAttempts(select, row) {
  const reports = row.kind === "report" && row.origin?.task ? artifactTaskReports.get(row.origin.task) ?? [] : [];
  writeHidden(select, reports.length < 2);
  if (select.hidden) return;
  const ordinals = artifactAttemptOrdinals(reports);
  const label = (one, at) => {
    if (at === 0) return t("artifacts.attempts.final", "최종 보고 · {{n}}편 중", { n: reports.length });
    const attempt = t("artifacts.attempts.nth", "{{n}}번째 시도", { n: ordinals.get(one.origin?.worker ?? one.id) });
    return `${attempt} · ${artifactClockWords(one.modified_ms)}`;
  };
  fillArtifactSelect(select, reports.map((one, at) => [one.id, label(one, at)]), row.id);
}

/* ---- 필터 — 창 안에서, 백엔드 없이 ------------------------------------- */

function artifactMatchesQuery(row, needle) {
  if (needle === "") return true;
  if (artifactBodyMatches?.has(row.id)) return true;
  const hay = [
    row.title,
    row.url ?? "",
    row.preview?.text ?? "",
    row.origin?.agent ?? "",
    row.origin?.model ?? "",
    row.origin?.task ?? "",
    row.origin?.worker ?? "",
    row.origin?.worktree ?? "",
  ].join("\n").toLowerCase();
  return needle.split(/\s+/).filter(Boolean).every((word) => hay.includes(word));
}

function artifactTabRow(tab) {
  return ARTIFACT_TABS.find((row) => row.tab === tab) ?? ARTIFACT_TABS[0];
}

function artifactTabOf(row) {
  return ARTIFACT_TAB_OF_KIND.get(row.kind) ?? "other";
}

/* 선 탭: 페이지·문서는 늘, 나머지는 카탈로그에 그 종류의 행이 하나라도 있을 때
 * — 거르개가 0으로 만든 탭은 서 있고, 행이 아예 없는 종류(오늘은 내보내기·
 * 대화록·기타)는 서지 않는다. */
function artifactVisibleTabs() {
  const held = new Set();
  for (const row of artifactRows.values()) held.add(artifactTabOf(row));
  if (artifactListing.byKind) {
    for (const [kind, n] of Object.entries(artifactListing.byKind)) if (n > 0) held.add(ARTIFACT_TAB_OF_KIND.get(kind) ?? "other");
  }
  if (artifactTaskListing.total > 0) held.add(ARTIFACT_TASKS_TAB);
  return ARTIFACT_TABS.filter((row) => row.tab === ARTIFACT_PAGES_TAB || row.tab === ARTIFACT_FLOW_TAB || held.has(row.tab));
}

/* 범위를 들고 온 도착이 설 탭 — 그 범위에 행이 있는 첫 탭. */
function artifactFirstTabWithRows() {
  const origin = artifactFilter.origin;
  for (const { tab } of ARTIFACT_TABS) {
    for (const row of artifactRows.values()) {
      if (artifactTabOf(row) !== tab) continue;
      if (origin && String(row.origin?.[origin.field] ?? "") !== origin.value) continue;
      if (!artifactFilter.showMissing && artifactMissing.has(row.id)) continue;
      return tab;
    }
  }
  return null;
}

/* 날의 시작 — 창의 시계와 시간대로. 기간과 무리가 같은 경계를 읽는다. */
function artifactDayStart(daysAgo, now = new Date()) {
  return new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysAgo).getTime();
}

function artifactSinceMs(period) {
  if (period === "today") return artifactDayStart(0);
  if (period === "week") return artifactDayStart(ARTIFACT_WEEK_DAYS - 1);
  return null;
}

function artifactPeriodOf(ms, today, week) {
  return ms >= today ? "today" : ms >= week ? "week" : "older";
}

/* 한 경로가 뿌리 아래인가 — 구성요소 단위로(`/a/acme-w`는 `/a/acme` 아래가
 * 아니다). 런타임의 `Path::starts_with`와 같은 판정. */
function artifactPathUnder(path, root) {
  if (!path || !root) return false;
  if (path === root) return true;
  const base = root.replace(/[\\/]+$/, "");
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`);
}

function artifactOriginInRoots(origin, roots) {
  return [origin.project, origin.worktree].some((path) => roots.some((root) => artifactPathUnder(path, root)));
}

/* 프로젝트 고르개의 칸. 창이 아는 프로젝트는 뿌리와 워크트리들을 함께 들고
 * (행의 워크트리는 프로젝트 폴더 밖에 산다) 행이 하나도 없어도 선다 — 흐름은 아티팩트가 아니라
 * 과업의 것이라(t-68458), 아직 낸 것이 없는 프로젝트도 고를 수 있어야 한다. 창이 모르는 경로는 제
 * 이름으로 선다. 수가 많은 것부터. 표 상한에 잘린 창은 든 행이 탭 하나 · 프로젝트 하나의 것이라, 다른
 * 곳의 칸은 런타임이 곳마다 센 것(`artifactPlaces`)에서 읽고 앞서 본 칸을 버리지 않는다. */
function artifactProjectChoices() {
  const known = projects.map((project) => ({ ...artifactProjectChoice(project), n: 0 }));
  const stray = new Map();
  const note = (origin, n) => {
    const path = origin.project ?? origin.worktree;
    if (!path) return;
    const home = known.find((choice) => artifactOriginInRoots(origin, choice.roots));
    if (home) {
      home.n += n;
      return;
    }
    const held = stray.get(path) ?? { value: path, label: basename(path), roots: [path], n: 0 };
    held.n += n;
    stray.set(path, held);
  };
  if (artifactPlaces) {
    for (const place of artifactPlaces) note(place, Object.values(place.by_kind ?? {}).reduce((sum, n) => sum + n, 0));
  } else {
    for (const row of artifactRows.values()) note(row.origin ?? {}, 1);
  }
  const choices = [...known, ...stray.values()];
  for (const previous of artifactProjects) {
    const keep = artifactListing.filtered || previous.value === artifactFilter.project;
    if (keep && !choices.some((choice) => choice.value === previous.value)) choices.push({ ...previous, n: 0 });
  }
  return choices.sort((a, b) => (b.n - a.n) || a.label.localeCompare(b.label));
}

/* 창이 아는 프로젝트 하나를 고르개의 칸으로: 그 뿌리와 워크트리들. */
function artifactProjectChoice(project) {
  return {
    value: project.path,
    label: project.name ?? basename(project.path),
    roots: [...new Set([project.path, ...project.worktrees.map((worktree) => worktree.path)])],
  };
}

/* 「프로젝트 없음」의 칸 — 뿌리가 없고, 곳을 말하지 않는 행이 그 칸의 것이다. */
function artifactNoProjectChoice() {
  return {
    value: ARTIFACT_NO_PROJECT,
    label: t(ARTIFACT_NO_PROJECT_WORD.key, ARTIFACT_NO_PROJECT_WORD.word),
    roots: [],
    none: true,
  };
}

/* 한 행이 고른 프로젝트의 것인가 — 「프로젝트 없음」은 곳을 말하지 않는 행, 나머지는 그 뿌리 아래의 행. */
function artifactInProject(row, project) {
  const origin = row.origin ?? {};
  if (project.none) return !origin.project && !origin.worktree;
  return artifactOriginInRoots(origin, project.roots);
}

/* 한 출처가 프로젝트 띠의 어느 칸에 서는가 — 그 칸의 값. 곳을 말하지 않으면 「프로젝트 없음」, 창이 아는
 * 프로젝트의 뿌리 아래면 그 프로젝트, 아니면 제 경로(창이 모르는 곳). 띠의 수와 카드의 프로젝트 낱말이 읽는다. */
function artifactPlaceValue(origin) {
  const path = origin.project ?? origin.worktree;
  if (!path) return ARTIFACT_NO_PROJECT;
  // 거르기는 그리기마다 돈다 — 행 하나의 칸은 프로젝트의 목록이 바뀔 때까지 같으니 한 번만 찾는다
  // (행 2,000에 칸 스물, 뿌리 열이면 그리기마다 견주기 40만 번이었다).
  const held = artifactPlaceMemo.get(origin);
  if (held?.of === artifactProjects) return held.value;
  const home = artifactProjects.find((choice) => artifactOriginInRoots(origin, choice.roots));
  const value = home ? home.value : path;
  artifactPlaceMemo.set(origin, { of: artifactProjects, value });
  return value;
}

/* 런타임이 곳마다 센 것(`by_place`)을 프로젝트 띠의 수로 모은다 — 곳 하나는 칸 하나에만 든다. */
function tallyArtifactPlaces(places) {
  const counts = new Map();
  for (const place of places) {
    const value = artifactPlaceValue(place);
    const held = counts.get(value) ?? new Map();
    for (const [kind, n] of Object.entries(place.by_kind ?? {})) {
      const tab = ARTIFACT_TAB_OF_KIND.get(kind) ?? "other";
      held.set(tab, (held.get(tab) ?? 0) + n);
    }
    counts.set(value, held);
  }
  return counts;
}

/* 사이드바가 지금 보는 프로젝트의 칸 — 없으면 목록의 첫 프로젝트, 그것도 없으면 null. */
function artifactViewedProject() {
  const here = projects.find((one) => one.path === activeProjectPath) ?? projects[0] ?? null;
  return here ? artifactProjectChoice(here) : null;
}

/* 거르개가 좁히는 프로젝트: 사람이 고른 것, 고르기 전이면 지금 보는 프로젝트, 「전체」를 골랐으면 없음. */
function artifactPickedProject() {
  if (artifactFilter.project === ARTIFACT_ALL_PROJECTS) return null;
  if (artifactFilter.project === null) return artifactViewedProject();
  if (artifactFilter.project === ARTIFACT_NO_PROJECT) return artifactNoProjectChoice();
  return artifactProjects.find((row) => row.value === artifactFilter.project) ?? null;
}

/* 지금 보는 프로젝트가 바뀌었다: 아티팩트는 그 프로젝트로 다시 선다. 사이드바에서 프로젝트를 누른 것이 띠에서
 * 앞서 고른 칸보다 새 말이다(2026-11-10 — 전에는 띠에서 한 번 고르면 사이드바의 프로젝트를 눌러도 그대로였다).
 * 다른 프로젝트나 「전체」는 띠에서 한 번 누르면 된다. */
function followArtifactsProject() {
  artifactFilter.project = null;
  const tab = artifactsTab();
  if (!tab) return;
  changeArtifactFilter(docHost(tab.pane, ARTIFACTS_TAB.kind));
}

/* 에이전트 고르개의 칸 — 행의 `origin.agent`, 수가 많은 것부터. */
function artifactAgentChoices() {
  const counts = new Map();
  for (const row of artifactRows.values()) {
    const agent = row.origin?.agent;
    if (agent) counts.set(agent, (counts.get(agent) ?? 0) + 1);
  }
  if (artifactFilter.agent && !counts.has(artifactFilter.agent)) counts.set(artifactFilter.agent, 0);
  return [...counts].sort((a, b) => (b[1] - a[1]) || a[0].localeCompare(b[0])).map(([agent]) => agent);
}

/* 거르기 — 탭을 뺀 모든 칸을 지난 행을 탭마다 세고, 그중 지금 탭의 것을
 * 새것부터 세운 뒤 날로 가른다. 탭의 수는 지금 거르개에서 그 탭을 누르면 설
 * 행의 수다. 표 상한에 잘린 창은 그 수를 런타임의 답(`by_kind`)에서 읽는다. */
function applyArtifactFilter() {
  const needle = artifactFilter.query.trim().toLowerCase();
  const tab = artifactTabRow(artifactFilter.tab).tab;
  const origin = artifactFilter.origin;
  const project = artifactPickedProject();
  const agent = artifactFilter.agent;
  const since = artifactSinceMs(artifactFilter.period);
  const counts = new Map(ARTIFACT_TABS.map((row) => [row.tab, 0]));
  const unlinked = new Map(ARTIFACT_TABS.map((row) => [row.tab, 0]));
  let missing = 0;
  const kept = [];
  // 프로젝트 띠의 수 — 프로젝트만 빼고 모든 칸을 지난 행을 곳마다 · 탭마다 센다. 잘린 창은 다른 프로젝트의 행을
  // 들고 있지 않으니 런타임이 센 것을 읽는다.
  const places = artifactPlaces ? tallyArtifactPlaces(artifactPlaces) : new Map();
  for (const row of artifactRows.values()) {
    if (agent && row.origin?.agent !== agent) continue;
    if (since !== null && row.modified_ms < since) continue;
    if (!artifactMatchesQuery(row, needle)) continue;
    const gone = artifactMissing.has(row.id);
    const rowTab = artifactTabOf(row);
    if (!artifactPlaces && (!gone || artifactFilter.showMissing)
        && (!origin || String(row.origin?.[origin.field] ?? "") === origin.value)) {
      const value = artifactPlaceValue(row.origin ?? {});
      const held = places.get(value) ?? new Map();
      held.set(rowTab, (held.get(rowTab) ?? 0) + 1);
      places.set(value, held);
    }
    if (project && !artifactInProject(row, project)) continue;
    // 작업 거르개만 빼고 나머지 칸을 지난, 작업 없는 행 — 그 거르개가 비운 탭이 이 수를 말한다.
    if (!row.origin?.task && (!gone || artifactFilter.showMissing)) unlinked.set(rowTab, unlinked.get(rowTab) + 1);
    if (origin && String(row.origin?.[origin.field] ?? "") !== origin.value) continue;
    if (gone && rowTab === tab) missing += 1;
    if (gone && !artifactFilter.showMissing) continue;
    counts.set(rowTab, counts.get(rowTab) + 1);
    if (rowTab === tab) kept.push(row);
  }
  const sumOfTab = (byKind, row) => row.kinds.reduce((sum, kind) => sum + (byKind[kind] ?? 0), 0);
  if (artifactListing.byKind) {
    for (const row of ARTIFACT_TABS) counts.set(row.tab, sumOfTab(artifactListing.byKind, row));
    for (const row of ARTIFACT_TABS) unlinked.set(row.tab, sumOfTab(artifactListing.unlinkedByKind ?? {}, row));
    missing = artifactListing.missingTotal;
  } else if (!artifactFilter.showMissing && artifactListing.missingByKind) {
    // 숨긴 행은 창에 없다 — 수는 런타임이 종류별로 센 것이다. 그 수는 카탈로그 전체의 것이라
    // 창 안의 거르개(출처·프로젝트·에이전트·기간·검색)로 좁힌 동안에는 이 탭의 수라고 말할 수
    // 없다: 그때 줄은 서지 않고, 「보기」로 불러낸 뒤에는 든 행에서 정확히 센다.
    const narrowed = Boolean(origin) || Boolean(project) || Boolean(agent) || since !== null || needle !== "";
    if (!narrowed) missing = Math.max(missing, sumOfTab(artifactListing.missingByKind, artifactTabRow(tab)));
  }
  // 작업별 탭의 수는 작업의 수다 — 런타임이 지금 거르개로 센 것.
  counts.set(ARTIFACT_TASKS_TAB, artifactTaskListing.total);
  artifactTabCounts = counts;
  artifactPlaceCounts = places;
  artifactUnlinkedCounts = unlinked;
  artifactMissingCount = artifactTabReadsTask(tab) ? 0 : missing;
  kept.sort((a, b) => (b.modified_ms - a.modified_ms) || (a.id < b.id ? -1 : 1));
  artifactOrder = kept.map((row) => row.id);
  const today = artifactDayStart(0);
  const week = artifactDayStart(ARTIFACT_WEEK_DAYS - 1);
  artifactGroups = [];
  kept.forEach((row, at) => {
    const period = artifactPeriodOf(row.modified_ms, today, week);
    const last = artifactGroups[artifactGroups.length - 1];
    if (last?.period === period) last.count += 1;
    else artifactGroups.push({ period, start: at, count: 1 });
  });
  // 과업별 탭과 흐름의 고른 행은 연 과업의 것이다 — 카드의 차례에 없다고 놓지 않는다.
  if (!artifactTabReadsTask(tab) && artifactSelectedId && !artifactOrder.includes(artifactSelectedId)
      && artifactLanding?.select !== artifactSelectedId) artifactSelectedId = null;
}

/* 본문 검색 — Enter 한 번이 백엔드의 회상 색인을 묻는 유일한 순간이다. 답은 id의
 * 집합이고, 창의 필터가 그 집합을 제 매치에 더한다. */
async function searchArtifactBodies(view) {
  const query = artifactFilter.query.trim();
  if (query === "") return;
  try {
    const answer = await invoke("artifact_search", { query });
    // 기다리는 사이에 검색어가 바뀌었으면 옛 답은 버린다 — 새 검색어는 제목만 찾았다.
    if (artifactFilter.query.trim() !== query) return;
    artifactBodyMatches = new Set((answer?.rows ?? []).map((row) => row.id));
    // 본문 검색의 답은 파일이 사라진 행도 싣는다 — 창이 숨긴 채로 들고 있지 않던 행이므로,
    // 사라졌다는 것을 함께 적어야 「보기」 전에는 서지 않는다.
    for (const id of answer?.missing ?? []) artifactMissing.add(id);
    for (const row of answer?.rows ?? []) if (!artifactRows.has(row.id)) artifactRows.set(row.id, row);
  } catch (error) {
    showError(String(error));
    return;
  }
  applyArtifactFilter();
  paintArtifactCards(view);
  paintArtifactHead(view);
}

/* ---- 판 짓기 ---------------------------------------------------------- */

const ARTIFACT_STUDIO_SURFACES = Object.freeze([
  { id: "compare", kind: "report", title: { key: "artifacts.studio.compare", word: "비교·결정" }, hint: { key: "artifacts.studio.compareHint", word: "차이를 선명하게" } },
  { id: "monitor", kind: "evidence", title: { key: "artifacts.studio.monitor", word: "대시보드" }, hint: { key: "artifacts.studio.monitorHint", word: "지금 상태를 한눈에" } },
  { id: "story", kind: "document", title: { key: "artifacts.studio.story", word: "설명·소개" }, hint: { key: "artifacts.studio.storyHint", word: "핵심이 기억되도록" } },
  { id: "operate", kind: "page", title: { key: "artifacts.studio.operate", word: "작은 앱" }, hint: { key: "artifacts.studio.operateHint", word: "직접 써 보는 아이디어" } },
]);
const ARTIFACT_STUDIO_EXPRESSIONS = Object.freeze([
  { id: "expressive", key: "artifacts.studio.expressive", word: "대담하고 풍부하게" },
  { id: "balanced", key: "artifacts.studio.balanced", word: "명확하고 균형 있게" },
  { id: "quiet", key: "artifacts.studio.quiet", word: "간결하고 차분하게" },
]);

function artifactStudioText(tag, className, key, word) {
  const node = document.createElement(tag);
  node.className = className;
  node.dataset.i18n = key;
  node.textContent = word;
  applyLocale(node);
  return node;
}

function buildArtifactStudio() {
  const studio = document.createElement("section");
  studio.className = "artifacts-studio";
  studio.hidden = true;
  const studioLabel = { key: "artifacts.studio.label", word: "아티팩트 디자인 스튜디오" };
  studio.dataset.i18nAria = studioLabel.key;
  studio.dataset.i18nSourcearialabel = studioLabel.word;
  studio.setAttribute("aria-label", t(studioLabel.key, studioLabel.word));
  // 고른 목적이 판의 머리다 — 글은 고를 때 입고(`openArtifactStudio`), 키를 달아
  // 로케일이 바뀌면 따라온다.
  const intro = document.createElement("div");
  intro.className = "artifacts-studio-intro";
  const glyph = document.createElement("span");
  glyph.className = "artifacts-studio-glyph";
  const heading = document.createElement("h2");
  heading.className = "artifacts-studio-title";
  const hint = document.createElement("span");
  hint.className = "artifacts-studio-hint";
  intro.append(glyph, heading, hint);

  const form = document.createElement("form");
  form.className = "artifacts-studio-form";
  form.hidden = true;
  const briefLabel = document.createElement("label");
  briefLabel.className = "artifacts-studio-brief-label";
  // Put translation on the text span so applyLocale never replaces its input.
  const briefText = artifactStudioText("span", "artifacts-studio-field-name", "artifacts.studio.brief", "무엇을 만들까요?");
  briefLabel.replaceChildren(briefText);
  const brief = document.createElement("textarea");
  brief.className = "settings-input artifacts-studio-brief";
  brief.required = true;
  brief.rows = 2;
  const briefPlaceholder = { key: "artifacts.studio.briefPlaceholder", word: "내용·독자·필요한 기능을 적어 주세요." };
  brief.dataset.i18nPlaceholder = briefPlaceholder.key;
  brief.dataset.i18nSourceplaceholder = briefPlaceholder.word;
  brief.placeholder = t(briefPlaceholder.key, briefPlaceholder.word);
  briefLabel.appendChild(brief);

  const options = document.createElement("div");
  options.className = "artifacts-studio-options";
  const expressionLabel = document.createElement("label");
  expressionLabel.className = "artifacts-studio-expression-label";
  expressionLabel.appendChild(artifactStudioText("span", "artifacts-studio-field-name", "artifacts.studio.expression", "표현"));
  const expression = document.createElement("select");
  expression.className = "settings-input artifacts-studio-expression";
  for (const row of ARTIFACT_STUDIO_EXPRESSIONS) {
    const option = artifactStudioText("option", "", row.key, row.word);
    option.value = row.id;
    expression.appendChild(option);
  }
  expressionLabel.appendChild(expression);
  const referenceLabel = document.createElement("label");
  referenceLabel.className = "artifacts-studio-reference-label";
  referenceLabel.appendChild(artifactStudioText("span", "artifacts-studio-field-name", "artifacts.studio.reference", "참고 자료·브랜드"));
  const reference = document.createElement("input");
  reference.className = "settings-input artifacts-studio-reference";
  const referencePlaceholder = { key: "artifacts.studio.referencePlaceholder", word: "파일·URL·브랜드 이름 (선택)" };
  reference.dataset.i18nPlaceholder = referencePlaceholder.key;
  reference.dataset.i18nSourceplaceholder = referencePlaceholder.word;
  reference.placeholder = t(referencePlaceholder.key, referencePlaceholder.word);
  referenceLabel.appendChild(reference);
  options.append(expressionLabel, referenceLabel);
  const destinationLabel = document.createElement("label");
  destinationLabel.className = "artifacts-studio-destination-label";
  destinationLabel.appendChild(artifactStudioText("span", "artifacts-studio-field-name", "artifacts.studio.destination", "초안을 받을 에이전트"));
  const destination = document.createElement("select");
  destination.className = "settings-input artifacts-studio-destination";
  destinationLabel.appendChild(destination);
  const actions = document.createElement("div");
  actions.className = "artifacts-studio-actions";
  const status = document.createElement("span");
  status.className = "artifacts-studio-status";
  status.setAttribute("role", "status");
  const close = artifactStudioText("button", "btn artifacts-studio-close", "artifacts.studio.close", "접기");
  close.type = "button";
  const send = artifactStudioText("button", "btn btn--primary artifacts-studio-send", "artifacts.studio.send", "초안 보내기");
  send.type = "submit";
  send.disabled = true;
  actions.append(status, close, send);
  form.append(briefLabel, options, destinationLabel, actions);
  studio.append(intro, form);
  applyLocale(studio);
  return studio;
}

/* 「새로 만들기 ▾」의 메뉴 — 스튜디오의 목적 넷과 빈 초안 하나. 스튜디오 띠가
 * 첫 화면의 229px를 쓰던 것을 이 한 단추가 대신한다. 목적을 고르면 그 목적의
 * 초안 폼이 갤러리 위에 서고, 빈 초안은 받을 에이전트를 묻는다(t-3952). */
function buildArtifactNewMenu() {
  const menu = document.createElement("div");
  menu.className = "note-pop artifacts-new-menu";
  menu.setAttribute("role", "menu");
  menu.dataset.i18nAria = ARTIFACT_LABELS.fresh.key;
  menu.dataset.i18nSourcearialabel = ARTIFACT_LABELS.fresh.word;
  menu.setAttribute("aria-label", t(ARTIFACT_LABELS.fresh.key, ARTIFACT_LABELS.fresh.word));
  // 창은 편집 중이 아닌 키를 스테이지의 키 싱크로 되돌린다 — 열린 동안 화살표는 메뉴의 것이다.
  menu.dataset.keyboardOwner = "true";
  menu.hidden = true;
  const item = (className, glyphName, title, hint) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = `note-pop-row artifacts-new-item ${className}`;
    button.setAttribute("role", "menuitem");
    const glyph = document.createElement("span");
    glyph.className = "artifacts-studio-glyph";
    glyph.innerHTML = icon(glyphName);
    const words = document.createElement("span");
    words.className = "artifacts-studio-choice-copy";
    words.append(
      artifactStudioText("strong", "artifacts-studio-choice-title", title.key, title.word),
      artifactStudioText("span", "artifacts-studio-choice-hint", hint.key, hint.word),
    );
    button.append(glyph, words);
    menu.appendChild(button);
    return button;
  };
  menu.appendChild(artifactStudioText("div", "note-pop-label", ARTIFACT_LABELS.studio.key, ARTIFACT_LABELS.studio.word));
  for (const surface of ARTIFACT_STUDIO_SURFACES) {
    const button = item("artifacts-studio-choice", ARTIFACT_KIND_GLYPH[surface.kind], surface.title, surface.hint);
    button.dataset.surface = surface.id;
    button.style.setProperty("--artifact-studio-accent", "var(--artifact-kind-" + surface.kind + ")");
  }
  const rule = document.createElement("div");
  rule.className = "artifacts-new-rule";
  rule.setAttribute("role", "separator");
  menu.appendChild(rule);
  item("artifacts-new-blank", "plus", ARTIFACT_LABELS.blank, ARTIFACT_LABELS.blankHint);
  applyLocale(menu);
  return menu;
}

function artifactNewMenuItems(view) {
  return [...view.querySelectorAll('.artifacts-new-menu [role="menuitem"]')];
}

function openArtifactNewMenu(view) {
  const menu = view.querySelector(".artifacts-new-menu");
  const button = view.querySelector(".artifacts-new");
  if (!overlayClosed(menu)) {
    closeArtifactNewMenu(view);
    return;
  }
  showing(menu);
  button.setAttribute("aria-expanded", "true");
  // 단추 아래, 오른쪽 끝을 맞춘다 — 창의 가장자리 안으로 들이는 여백은 간격 토큰 하나.
  const gap = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--space-1")) || 0;
  const at = button.getBoundingClientRect();
  const box = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(gap, Math.min(at.right - box.width, window.innerWidth - box.width - gap))}px`;
  menu.style.top = `${Math.max(gap, Math.min(at.bottom + gap, window.innerHeight - box.height - gap))}px`;
  artifactNewMenuItems(view)[0]?.focus();
}

function closeArtifactNewMenu(view, { refocus = true } = {}) {
  const menu = view.querySelector(".artifacts-new-menu");
  if (overlayClosed(menu)) return;
  closing(menu);
  const button = view.querySelector(".artifacts-new");
  button.setAttribute("aria-expanded", "false");
  if (refocus) button.focus();
}

function openArtifactStudio(view, surfaceId) {
  const surface = ARTIFACT_STUDIO_SURFACES.find((row) => row.id === surfaceId);
  if (!surface) return;
  const studio = view.querySelector(".artifacts-studio");
  const form = view.querySelector(".artifacts-studio-form");
  if (form.dataset.surface !== surface.id || form.hidden) invalidateArtifactStudio(view);
  form.dataset.surface = surface.id;
  form.hidden = false;
  studio.hidden = false;
  studio.style.setProperty("--artifact-studio-accent", "var(--artifact-kind-" + surface.kind + ")");
  studio.querySelector(".artifacts-studio-glyph").innerHTML = icon(ARTIFACT_KIND_GLYPH[surface.kind]);
  const heading = studio.querySelector(".artifacts-studio-title");
  heading.dataset.i18n = surface.title.key;
  heading.textContent = t(surface.title.key, surface.title.word);
  const hint = studio.querySelector(".artifacts-studio-hint");
  hint.dataset.i18n = surface.hint.key;
  hint.textContent = t(surface.hint.key, surface.hint.word);
  view.querySelector(".artifacts-studio-brief").focus();
  paintArtifactCards(view);
  paintArtifactStudio(view);
}

/* 폼을 떠난다 — 초안의 글은 폼에 남고(숨겨질 뿐), 보내던 청은 세대가 바뀌어 낡는다.
 * 초점은 건드리지 않는다: 그림 쪽(`paintArtifactStudio`)에서도 부르기 때문이다. */
function leaveArtifactStudioForm(view) {
  const form = view.querySelector(".artifacts-studio-form");
  form.hidden = true;
  view.querySelector(".artifacts-studio").hidden = true;
  invalidateArtifactStudio(view);
}

/* 「접기」와 Esc — 폼이 물러나고 갤러리가 그 높이를 되받으며, 초점은 폼을 연
 * 단추로 돌아간다. */
function closeArtifactStudio(view) {
  leaveArtifactStudioForm(view);
  view.querySelector(".artifacts-new").focus();
  paintArtifactCards(view);
}

function invalidateArtifactStudio(view) {
  const form = view.querySelector(".artifacts-studio-form");
  form._draftGeneration = (form._draftGeneration ?? 0) + 1;
  delete form.dataset.sent;
  say(view.querySelector(".artifacts-studio-status"), () => "");
}

function paintArtifactStudio(view) {
  const form = view.querySelector(".artifacts-studio-form");
  const destination = view.querySelector(".artifacts-studio-destination");
  const seats = artifactDraftSeats();
  const previous = destination.value;
  const rows = seats.map(seat => ({ value: String(seat.term), text: paneTitleOf(seat.tab, seat.term) || tabLabel(seat.tab) }));
  const names = rows.map(row => row.text);
  rows.forEach((row, index) => {
    if (names.filter(name => name === row.text).length > 1) {
      row.text += " · " + t("terminal.numbered", "터미널 {{n}}", { n: seats[index].term });
    }
  });
  if (seats.length !== 1 || destination.dataset.hadSeat === "true") {
    rows.unshift({ value: "", text: t("artifacts.studio.chooseAgent", "에이전트를 선택하세요") });
  }
  if (JSON.stringify(rows) !== destination.dataset.rows) {
    destination.replaceChildren(...rows.map(row => {
      const option = document.createElement("option");
      option.value = row.value; option.textContent = row.text;
      return option;
    }));
    destination.value = rows.some(row => row.value === previous) ? previous : (previous ? "" : rows[0]?.value ?? "");
    destination.dataset.rows = JSON.stringify(rows);
  }
  const seat = seats.find(row => String(row.term) === destination.value) ?? null;
  if (seat) destination.dataset.hadSeat = "true";
  view.querySelector(".artifacts-studio-send").disabled = form.dataset.sending === "true" || seat === null
    || !view.querySelector(".artifacts-studio-brief").value.trim();
  const status = view.querySelector(".artifacts-studio-status");
  say(status, () => seats.length === 0
    ? t("artifacts.newNoPane", "초안을 넣을 에이전트 판이 없습니다")
    : form.dataset.sent === "true" ? t("artifacts.studio.sent", "에이전트 입력줄에 초안을 넣었습니다.") : "");
}

function artifactStudioPrompt(view) {
  const form = view.querySelector(".artifacts-studio-form");
  const surface = ARTIFACT_STUDIO_SURFACES.find((row) => row.id === form.dataset.surface);
  const expression = ARTIFACT_STUDIO_EXPRESSIONS.find((row) => row.id === view.querySelector(".artifacts-studio-expression").value);
  const brief = view.querySelector(".artifacts-studio-brief").value.trim();
  if (!surface || !expression || !brief) return "";
  return t("artifacts.studio.request",
    "artifact-design 스킬을 사용해 완성도 높은 HTML 아티팩트를 만들어 주세요.\n목적: {{surface}}\n표현: {{expression}}\n참고 자료: {{reference}}\n\n{{brief}}\n\n내용에 맞는 구성과 디자인 토큰을 정하고 실제 기능을 구현하세요. 필요한 경우에만 시안을 비교하고, 조절값은 발행 파일에도 반영하세요. 브라우저에서 반응형·테마·상호작용을 확인한 HTML 파일을 zerocode-artifact publish --file-path <절대 경로.html>로 이 창의 아티팩트 갤러리에 발행하고, 답으로 받은 id와 버전을 알려 주세요. 나중에 고칠 때는 같은 원본 경로로 다시 발행해야 같은 아티팩트의 새 버전이 됩니다.",
    {
      surface: t(surface.title.key, surface.title.word),
      expression: t(expression.key, expression.word),
      reference: view.querySelector(".artifacts-studio-reference").value.trim() || t("artifacts.studio.noReference", "별도 지정 없음"),
      brief,
    });
}

async function sendArtifactStudio(view) {
  const form = view.querySelector(".artifacts-studio-form");
  if (form.dataset.sending === "true") return;
  const prompt = artifactStudioPrompt(view);
  const destination = view.querySelector(".artifacts-studio-destination").value;
  const seat = artifactDraftSeats().find(row => String(row.term) === destination);
  if (!prompt || !seat) return;
  const generation = form._draftGeneration;
  const current = () => form.isConnected && !form.hidden && form._draftGeneration === generation
    && view.querySelector(".artifacts-studio-destination").value === destination;
  form.dataset.sending = "true";
  delete form.dataset.sent;
  paintArtifactStudio(view);
  try {
    if (await draftIntoAgentPane(seat, prompt, { shouldFocus: current }) && current()) form.dataset.sent = "true";
  } catch (error) {
    showError(error);
  } finally {
    delete form.dataset.sending;
    paintArtifactStudio(view);
  }
}

function buildArtifactsView() {
  const root = document.createElement("section");
  root.className = "file-view artifacts-view";
  root.id = "artifacts-view";
  root.hidden = true;
  // 목록이나 서랍에 초점이 있는 동안 키는 여기 머문다 — 이 표시가 없으면 첫 키 입력에 터미널의
  // 키 받침이 초점을 가져가, Tab이 서랍의 단추에 닿지 못한다(t-36910).
  root.dataset.keyboardOwner = "true";
  root.dataset.i18nAria = "artifacts.title";
  root.setAttribute("aria-label", t("artifacts.title", "아티팩트"));

  const head = document.createElement("header");
  head.className = "artifacts-head";
  // 프로젝트가 머리의 맨 앞이다(t-68458). 2026-11-10부터는 이름 위에 덮인 고르개 대신 띠다: 프로젝트마다 칸 하나,
  // 그 칸을 누르면 그 프로젝트의 것만 선다 — 「전체」와 「프로젝트 없음」도 칸이다. 칸은 그릴 때 짓는다
  // (`paintArtifactProjects`): 프로젝트의 목록은 창과 카탈로그가 정한다.
  const projectPick = ARTIFACT_PICKS.find((row) => row.pick === "project");
  const strip = document.createElement("div");
  strip.className = "artifacts-projects";
  strip.setAttribute("role", "radiogroup");
  // 화살표는 띠의 것 — 키 싱크가 누를 때마다 초점을 가져가지 않게.
  strip.dataset.keyboardOwner = "true";
  strip.dataset.i18nAria = projectPick.key;
  strip.setAttribute("aria-label", t(projectPick.key, projectPick.word));
  // 「새 N · 모두 읽음」 — 아직 열지 않은 발행이 있을 때만 선다. 누르면 그 표시를 한 번에 내린다.
  const unseenClear = document.createElement("button");
  unseenClear.type = "button";
  unseenClear.className = "artifacts-unseen-clear";
  unseenClear.hidden = true;
  const query = document.createElement("input");
  query.className = "settings-input artifacts-query";
  query.type = "search";
  query.dataset.i18nPlaceholder = ARTIFACT_SEARCH.key;
  query.placeholder = t(ARTIFACT_SEARCH.key, ARTIFACT_SEARCH.word);
  query.dataset.i18nAria = ARTIFACT_SEARCH.key;
  query.setAttribute("aria-label", t(ARTIFACT_SEARCH.key, ARTIFACT_SEARCH.word));
  const kinds = document.createElement("div");
  kinds.className = "artifacts-tabs";
  kinds.setAttribute("role", "tablist");
  // 화살표는 탭 목록의 것 — 키 싱크가 누를 때마다 초점을 가져가지 않게.
  kinds.dataset.keyboardOwner = "true";
  kinds.dataset.i18nAria = "artifacts.kinds";
  kinds.setAttribute("aria-label", t("artifacts.kinds", "종류"));
  for (const row of ARTIFACT_TABS) {
    const one = document.createElement("button");
    one.type = "button";
    one.className = "artifacts-tab";
    one.setAttribute("role", "tab");
    one.dataset.artifactTab = row.tab;
    one.setAttribute("aria-selected", row.tab === artifactFilter.tab ? "true" : "false");
    one.tabIndex = row.tab === artifactFilter.tab ? 0 : -1;
    const word = document.createElement("span");
    word.dataset.i18n = row.key;
    word.textContent = row.word;
    const count = document.createElement("span");
    count.className = "artifacts-tab-count";
    one.append(word, count);
    kinds.appendChild(one);
  }
  // 고르개 셋은 제 이름표를 단 기본 select다 — 키보드·보조 기술이 거저 온다. 프로젝트는 머리의 맨 앞의 띠다.
  const picks = ARTIFACT_PICKS.filter((row) => row !== projectPick).map((row) => {
    const label = document.createElement("label");
    label.className = "artifacts-pick";
    const name = document.createElement("span");
    name.className = "artifacts-pick-name";
    name.dataset.i18n = row.key;
    name.textContent = row.word;
    const select = document.createElement("select");
    select.className = "settings-input artifacts-pick-select";
    select.dataset.artifactPick = row.pick;
    label.append(name, select);
    return label;
  });
  const origins = document.createElement("div");
  origins.className = "artifacts-origins";
  const originChip = document.createElement("span");
  originChip.className = "artifacts-origin-chip";
  originChip.hidden = true;
  const originClear = document.createElement("button");
  originClear.type = "button";
  originClear.className = "btn artifacts-origin-clear";
  originClear.innerHTML = icon("x");
  originClear.dataset.i18nAria = "artifacts.clearOrigin";
  originClear.setAttribute("aria-label", t("artifacts.clearOrigin", "출처 필터 지우기"));
  originClear.hidden = true;
  origins.append(originChip, originClear);
  const gap = document.createElement("span");
  gap.className = "artifacts-gap";
  const stat = document.createElement("span");
  stat.className = "artifacts-stat";
  const refresh = document.createElement("button");
  refresh.type = "button";
  refresh.className = "btn artifacts-refresh";
  refresh.innerHTML = icon("refresh");
  refresh.dataset.i18nAria = "artifacts.refresh";
  refresh.setAttribute("aria-label", t("artifacts.refresh", "다시 읽기"));
  // 「새로 만들기 ▾」: 스튜디오의 목적 넷과 빈 초안을 여는 메뉴. 어느 길이든
  // 사람이 고른 에이전트의 입력줄에 초안을 넣는다(t-3952) — 창이 직접 만들 길은
  // 없고, 받을 곳을 창이 짐작하지도 않는다.
  const fresh = document.createElement("button");
  fresh.type = "button";
  fresh.className = "btn btn--primary artifacts-new";
  fresh.setAttribute("aria-haspopup", "menu");
  fresh.setAttribute("aria-expanded", "false");
  // 초점이 여기 있는 동안 Enter·Space 는 이 단추의 것 — 창의 키 싱크 되찾기
  // (shell-input.js `rearmKeySink`)가 Esc 로 돌아온 초점을 다시 가져가지 않게.
  fresh.dataset.keyboardOwner = "true";
  fresh.innerHTML = icon("plus");
  const freshWord = document.createElement("span");
  freshWord.dataset.i18n = ARTIFACT_LABELS.fresh.key;
  freshWord.textContent = ARTIFACT_LABELS.fresh.word;
  const freshChevron = document.createElement("span");
  freshChevron.className = "artifacts-new-chevron";
  freshChevron.setAttribute("aria-hidden", "true");
  freshChevron.innerHTML = icon("chevron-down");
  fresh.append(freshWord, freshChevron);
  head.append(strip, unseenClear, gap, stat, refresh, fresh, kinds, ...picks, query, origins);

  const trouble = document.createElement("p");
  trouble.className = "artifacts-error";
  trouble.hidden = true;

  const body = document.createElement("div");
  body.className = "artifacts-body";
  const grid = document.createElement("div");
  grid.className = "artifacts-grid";
  grid.tabIndex = 0;
  grid.setAttribute("role", "listbox");
  grid.dataset.i18nAria = "artifacts.grid";
  grid.setAttribute("aria-label", t("artifacts.grid", "아티팩트 카드"));
  const spacer = document.createElement("div");
  spacer.className = "artifacts-spacer";
  const cards = document.createElement("div");
  cards.className = "artifacts-cards";
  // 날의 무리 머리 셋 — 판마다 한 번 짓고, 그리기는 자리만 옮긴다(카드 풀과 같은
  // 규칙: 전환이 노드를 만들지 않는다). 목록 상자 안의 머리라 읽는 기계에는
  // 숨긴다 — 카드마다 제 날의 낱말(「…에 편집됨」)을 이미 말한다.
  for (const row of ARTIFACT_PERIODS) {
    const group = document.createElement("p");
    group.className = "artifacts-group";
    group.dataset.period = row.period;
    group.setAttribute("aria-hidden", "true");
    group.dataset.i18n = row.key;
    group.textContent = row.word;
    group.hidden = true;
    cards.appendChild(group);
  }
  // 사라진 파일의 한 줄은 목록 아래 바닥에 선다 — 긴 목록의 끝에 묻히지 않고,
  // 목록 상자 안에 단추를 두지 않는다.
  const missing = document.createElement("p");
  missing.className = "artifacts-missing";
  missing.hidden = true;
  const missingWord = document.createElement("span");
  missingWord.className = "artifacts-missing-word";
  const missingSep = document.createElement("span");
  missingSep.setAttribute("aria-hidden", "true");
  missingSep.textContent = "·";
  const missingToggle = document.createElement("button");
  missingToggle.type = "button";
  missingToggle.className = "artifacts-missing-toggle";
  missing.append(missingWord, missingSep, missingToggle);
  // 작업 거르개가 비운 탭의 한 줄(t-36910): 빈 목록 대신 「이 작업에 연결된 … 0 · 작업에
  // 연결 안 된 것 N」과 「보기」. 사라진 파일의 줄처럼 목록 상자 밖 바닥에 선다.
  const unlinked = document.createElement("p");
  unlinked.className = "artifacts-unlinked";
  unlinked.hidden = true;
  const unlinkedWord = document.createElement("span");
  unlinkedWord.className = "artifacts-unlinked-word";
  const unlinkedShow = document.createElement("button");
  unlinkedShow.type = "button";
  unlinkedShow.className = "artifacts-unlinked-show";
  unlinkedShow.dataset.i18n = "artifacts.missing.show";
  unlinkedShow.textContent = t("artifacts.missing.show", "보기");
  unlinked.append(unlinkedWord, unlinkedShow);
  // 빈 화면(2026-11-06): 그림 · 한 줄 · 설명 · 할 일 단추. 말은 그리기마다 t()가 정한다 — 검색이 비운 것과
  // 정말 빈 것이 다른 말을 한다(`paintArtifactEmpty`).
  const empty = document.createElement("div");
  empty.className = "artifacts-empty";
  empty.hidden = true;
  const emptyMark = document.createElement("span");
  emptyMark.className = "artifacts-empty-mark";
  emptyMark.innerHTML = icon("sparkles");
  const emptyWord = document.createElement("p");
  emptyWord.className = "artifacts-empty-word";
  emptyWord.textContent = t("artifacts.empty", "아직 아티팩트가 없습니다");
  const emptyHint = document.createElement("p");
  emptyHint.className = "artifacts-empty-hint";
  emptyHint.textContent = t(
    "artifacts.emptyHint",
    "에이전트가 만든 페이지, claude.ai 아티팩트, 보고서와 스크린샷이 출처와 함께 모입니다.",
  );
  const emptyAct = document.createElement("button");
  emptyAct.type = "button";
  emptyAct.className = "btn artifacts-empty-act";
  emptyAct.textContent = t(ARTIFACT_LABELS.fresh.key, ARTIFACT_LABELS.fresh.word);
  empty.append(emptyMark, emptyWord, emptyHint, emptyAct);
  grid.append(spacer, cards, empty);
  const main = document.createElement("div");
  main.className = "artifacts-main";
  main.append(buildArtifactFlow(), ...buildArtifactTaskList(), grid, unlinked, missing);
  body.append(main, buildArtifactGrip(), buildArtifactDrawer());
  root.append(head, buildArtifactStudio(), trouble, body, buildArtifactNewMenu());
  return root;
}

/* 목록과 서랍 사이의 손잡이(2026-11-06) — WAI-ARIA Window Splitter: 끌기 · 두 번 눌러 기본 · ←/→ · Home/End.
 * 값은 서랍의 폭(px)이다. 카드를 고르기 전에는 서지 않는다(`paintArtifactDrawer`). */
function buildArtifactGrip() {
  const grip = document.createElement("div");
  grip.className = "artifacts-grip";
  grip.hidden = true;
  grip.tabIndex = 0;
  grip.setAttribute("role", "separator");
  grip.setAttribute("aria-orientation", "vertical");
  // 초점을 받는 손잡이는 제 값을 말한다(WAI-ARIA): 서랍의 폭(px). 처음은 토큰의 바탕 폭이고, 서랍을 지켜보는
  // 관찰자가 실제 폭으로 갈아 적는다.
  grip.setAttribute("aria-valuemin", "0");
  grip.setAttribute("aria-valuenow", "0");
  labelButton(grip, t(ARTIFACT_LABELS.grip.key, ARTIFACT_LABELS.grip.word));
  return grip;
}

/* 서랍 머리의 조용한 행동 하나 — 그림과 이름. 좁은 서랍에서는 이름이 접히고 풍선과 접근성 이름이 말한다. */
function artifactActButton(className, row) {
  const one = document.createElement("button");
  one.type = "button";
  one.className = `artifact-detail-act ${className}`;
  one.innerHTML = icon(row.glyph);
  const label = document.createElement("span");
  label.dataset.i18n = row.key;
  label.textContent = t(row.key, row.word);
  one.appendChild(label);
  one.dataset.i18nAria = row.key;
  labelButton(one, t(row.key, row.word));
  return one;
}

function artifactMetaRow(list, row) {
  const term = document.createElement("dt");
  term.dataset.i18n = row.key;
  term.textContent = t(row.key, row.word);
  const value = document.createElement("dd");
  value.dataset.meta = row.field;
  list.append(term, value);
}

/* ---- 글 점검 배지 (t-32786) -------------------------------------------------
 *
 * 에이전트가 사람에게 쓴 글 — 원장이 받은 `worker_done` 요약(보드의 끝난 행)과 아티팩트
 * 서랍의 보고서 — 을 백엔드가 센 숫자(`plain_text::lint`) 그대로 한 줄로 말한다. 규칙과
 * 한도는 백엔드의 것이고 여기는 그 수를 그릴 뿐이다: 거절도 경고색도 없고, 센 것이 없으면
 * 「걸린 것 없음」이다. 센 수가 없는 답(쓴 요약이 없음·센 문장이 없음)이면 `null` — 부르는
 * 쪽이 줄을 숨긴다. 서랍과 데스크 행이 이 한 함수를 쓴다. */
function writingBadgeWords(lint) {
  if (!lint || typeof lint !== "object" || !(Number(lint.sentences) > 0)) return null;
  const unit = lint.lang === "en" ? t("writing.unitWords", "단어") : t("writing.unitChars", "자");
  const counts = {
    avg: Number(lint.avg_len) || 0,
    unit,
    long: Number(lint.long_sentences) || 0,
    words: Number(lint.words) || 0,
    patterns: Number(lint.patterns) || 0,
  };
  const noted = counts.long + counts.words + counts.patterns > 0;
  const hits = (Array.isArray(lint.hits) ? lint.hits : [])
    .map((hit) => t("writing.hit", "‘{{find}}’ → {{plain}} ×{{count}}", {
      find: String(hit.find), plain: String(hit.plain), count: Number(hit.count) || 0,
    }))
    .join(" · ");
  const tip = [
    t("writing.tip", "{{sentences}}문장을 센 결과입니다. 한 문장이 {{limit}}{{unit}}를 넘으면 긴 문장입니다. 세기만 하고 글을 거절하지 않습니다.",
      { sentences: Number(lint.sentences), limit: Number(lint.limit) || 0, unit }),
    lint.cut ? t("writing.tipCut", "글이 길어 앞부분만 읽었습니다.") : "",
    hits,
  ].filter(Boolean).join(" ");
  return {
    noted,
    hits,
    tip,
    text: noted
      ? t("writing.badge", "글 점검 · 문장 평균 {{avg}}{{unit}} · 긴 문장 {{long}} · 바꿀 말 {{words}} · 직역투 {{patterns}}", counts)
      : t("writing.badgeClean", "글 점검 · 문장 평균 {{avg}}{{unit}} · 걸린 것 없음", counts),
  };
}

/* 「세부 정보」 단추가 제 구역을 가리키는 이름표(`aria-controls`)의 일련번호. 판은 리프마다
 * 복제되므로 id는 서랍을 지을 때마다 새로 나온다. */
let artifactDrawerSerial = 0;

/* 서랍 (t-36910). 머리는 한 줄이다 — 작업 · 반영 · 무엇의 언제 · 만든 이 · [이 작업의 보고서] —
 * 그리고 크기·경로·런·워커·커밋과 행동들은 「세부 정보」 뒤에 접힌다. 본문은 서랍과 함께
 * 흐르고(안쪽에 따로 스크롤되는 상자가 없다), 긴 보고서에는 머리 아래 붙어 있는 목차가 선다.
 * 증거는 JSON 원문이 아니라 런타임이 읽어 준 요약(`digest`)으로 그린다. */
/* 서랍의 단추 하나 — 그림과 그 낱말(`{ glyph, key, word }`의 행). 머리의 「열기」·세부 정보의 행동·
 * 점프가 같은 조립기로 짓는다. 낱말은 `applyLocale`이 키로 다시 읽는다. */
function artifactWordButton(className, row) {
  const one = document.createElement("button");
  one.type = "button";
  one.className = `btn ${className}`;
  one.innerHTML = icon(row.glyph);
  const label = document.createElement("span");
  label.dataset.i18n = row.key;
  label.textContent = t(row.key, row.word);
  one.appendChild(label);
  return one;
}

function buildArtifactDrawer() {
  const drawer = document.createElement("aside");
  drawer.className = "artifacts-drawer";
  drawer.dataset.i18nAria = "artifacts.drawer";
  drawer.setAttribute("aria-label", t("artifacts.drawer", "아티팩트 상세"));
  const empty = document.createElement("p");
  empty.className = "artifacts-drawer-empty";
  empty.dataset.i18n = "artifacts.drawerEmpty";
  empty.textContent = t("artifacts.drawerEmpty", "카드를 고르면 미리보기와 출처가 여기에 섭니다.");
  const detail = document.createElement("div");
  detail.className = "artifacts-detail";
  detail.hidden = true;

  const bar = document.createElement("header");
  bar.className = "artifact-detail-bar";
  // 목록으로 돌아가는 손 — 읽는 칸이 목록을 덮는 좁은 판의 작업별 탭에서만 선다(CSS가 고른다).
  const back = document.createElement("button");
  back.type = "button";
  back.className = "artifact-detail-back";
  back.dataset.i18n = "artifacts.tasks.back";
  back.textContent = t("artifacts.tasks.back", "목록");
  const task = document.createElement("button");
  task.type = "button";
  task.className = "artifact-detail-task";
  task.hidden = true;
  const landing = document.createElement("span");
  landing.className = "artifact-detail-landing";
  landing.hidden = true;
  const when = document.createElement("span");
  when.className = "artifact-detail-when";
  const maker = document.createElement("span");
  maker.className = "artifact-detail-maker";
  const attempts = document.createElement("select");
  attempts.className = "artifact-detail-attempts settings-input";
  attempts.hidden = true;
  attempts.dataset.i18nAria = "artifacts.attempts.label";
  attempts.setAttribute("aria-label", t("artifacts.attempts.label", "이 작업의 보고서"));
  const gap = document.createElement("span");
  gap.className = "artifact-detail-gap";
  // 「열기」(t-55370): 창 안에서 열리는 것(페이지·문서·claude.ai)은 머리에서 한 번에 연다. 그때 세부
  // 정보 안의 「열기」는 물러난다 — 한 가지 일에 단추 둘을 두지 않는다.
  const open = artifactWordButton("btn--primary artifact-detail-open", ARTIFACT_ACTIONS.find((row) => row.action === "open"));
  open.hidden = true;
  const more = document.createElement("button");
  more.type = "button";
  more.className = "artifact-detail-more";
  more.dataset.i18n = "artifacts.detail.more";
  more.textContent = t("artifacts.detail.more", "세부 정보");
  more.setAttribute("aria-expanded", "false");
  // 종류 배지 · 넓게 읽기 · Finder에서 보기 · 경로 복사(2026-11-06) — 「세부 정보」를 펼치지 않고. 삭제는 그 안에 남는다.
  const kind = document.createElement("span");
  kind.className = "artifact-detail-kind";
  const wide = artifactActButton("artifact-detail-wide", ARTIFACT_LABELS.wide);
  wide.setAttribute("aria-pressed", "false");
  const reveal = artifactActButton("artifact-detail-reveal", ARTIFACT_LABELS.reveal);
  const copy = artifactActButton("artifact-detail-copy", ARTIFACT_LABELS.copy);
  bar.append(back, task, kind, landing, when, maker, attempts, gap, open, wide, reveal, copy, more);

  const facts = document.createElement("div");
  facts.className = "artifact-detail-facts";
  artifactDrawerSerial += 1;
  facts.id = `artifact-detail-facts-${artifactDrawerSerial}`;
  facts.hidden = true;
  more.setAttribute("aria-controls", facts.id);
  const meta = document.createElement("dl");
  meta.className = "artifact-meta";
  for (const row of ARTIFACT_META_ROWS) artifactMetaRow(meta, row);
  artifactMetaRow(meta, ARTIFACT_META_LANDING);
  for (const row of ARTIFACT_ORIGIN_FIELDS) artifactMetaRow(meta, row);
  artifactMetaRow(meta, ARTIFACT_META_RETENTION);
  // 출처 칸이 하나도 서지 않는 행 — 카드는 그 자리를 비워 두고, 여기서만 말한다.
  const noOrigin = document.createElement("p");
  noOrigin.className = "artifact-no-origin";
  noOrigin.dataset.i18n = "artifacts.noOrigin";
  noOrigin.textContent = t("artifacts.noOrigin", "출처 없음");
  noOrigin.hidden = true;
  const links = document.createElement("div");
  links.className = "artifact-origin-links";
  for (const row of ARTIFACT_JUMPS) {
    const one = artifactWordButton("artifact-jump", row);
    one.dataset.artifactJump = row.jump;
    links.appendChild(one);
  }
  const actions = document.createElement("div");
  actions.className = "artifact-actions";
  for (const row of ARTIFACT_ACTIONS) {
    const one = artifactWordButton(`artifact-action${row.action === "delete" ? " btn--halt" : ""}`, row);
    one.dataset.artifactAction = row.action;
    actions.appendChild(one);
  }
  facts.append(meta, noOrigin, links, actions);

  const title = document.createElement("h2");
  title.className = "artifact-detail-title";

  // 목차 — 긴 보고서에만 서고, 머리 아래 붙어 있다. 칸은 본문을 그린 뒤에 채운다.
  const outline = document.createElement("nav");
  outline.className = "artifact-outline";
  outline.hidden = true;
  outline.dataset.i18nAria = "artifacts.outline.label";
  outline.setAttribute("aria-label", t("artifacts.outline.label", "보고서 목차"));
  const outlineToggle = document.createElement("button");
  outlineToggle.type = "button";
  outlineToggle.className = "artifact-outline-toggle";
  outlineToggle.setAttribute("aria-expanded", "false");
  const outlineNow = document.createElement("span");
  outlineNow.className = "artifact-outline-now";
  const outlineList = document.createElement("ol");
  outlineList.className = "artifact-outline-list";
  outlineList.hidden = true;
  // 넓게 읽기에서 목차는 글 곁의 열이다 — 그 머리 한 줄.
  const outlineRail = document.createElement("p");
  outlineRail.className = "artifact-outline-rail-head";
  outlineRail.dataset.i18n = ARTIFACT_LABELS.outlineRail.key;
  outlineRail.textContent = t(ARTIFACT_LABELS.outlineRail.key, ARTIFACT_LABELS.outlineRail.word);
  outline.append(outlineToggle, outlineNow, outlineRail, outlineList);

  const preview = document.createElement("div");
  preview.className = "artifact-preview";
  const md = document.createElement("div");
  md.className = "md-body artifact-preview-md";
  md.hidden = true;
  const img = document.createElement("img");
  img.className = "artifact-preview-image";
  img.alt = "";
  img.hidden = true;
  // 증거의 요약 — 한 줄의 수, 단계의 목록(또는 값의 목록), 그리고 접힌 원문.
  const digest = document.createElement("div");
  digest.className = "artifact-digest";
  digest.hidden = true;
  const digestSummary = document.createElement("p");
  digestSummary.className = "artifact-digest-summary";
  const digestNotes = document.createElement("p");
  digestNotes.className = "artifact-digest-notes";
  const digestRows = document.createElement("ol");
  digestRows.className = "artifact-digest-rows";
  const digestFacts = document.createElement("ul");
  digestFacts.className = "artifact-digest-facts";
  const raw = document.createElement("details");
  raw.className = "artifact-digest-raw";
  const rawWord = document.createElement("summary");
  rawWord.dataset.i18n = "artifacts.digest.raw";
  rawWord.textContent = t("artifacts.digest.raw", "원문 보기");
  const rawText = document.createElement("pre");
  rawText.className = "artifact-digest-raw-text";
  raw.append(rawWord, rawText);
  digest.append(digestSummary, digestNotes, digestRows, digestFacts, raw);
  const text = document.createElement("pre");
  text.className = "artifact-preview-text";
  text.hidden = true;
  const none = document.createElement("p");
  none.className = "artifact-preview-none";
  none.hidden = true;
  const truncated = document.createElement("p");
  truncated.className = "artifact-preview-truncated";
  truncated.dataset.i18n = "artifacts.previewTruncated";
  truncated.textContent = t("artifacts.previewTruncated", "표 상한까지만 보입니다 — 전체는 「열기」로.");
  truncated.hidden = true;
  // 글 점검 한 줄(t-32786): 센 수와, 걸린 말과 바꿔 쓸 말. 본문 아래에 서고, 센 수가 없으면 숨는다.
  const writing = document.createElement("p");
  writing.className = "artifact-preview-writing";
  writing.hidden = true;
  const writingLine = document.createElement("span");
  writingLine.className = "artifact-preview-writing-line";
  const writingHits = document.createElement("span");
  writingHits.className = "artifact-preview-writing-hits";
  writing.append(writingLine, writingHits);
  // 그림이 아직 없는 페이지: 막다른 한 줄 대신 그림 자리와 「열기」(2026-11-06).
  const placeholder = document.createElement("div");
  placeholder.className = "artifact-preview-placeholder";
  placeholder.hidden = true;
  const placeholderWord = document.createElement("span");
  placeholderWord.dataset.i18n = ARTIFACT_LABELS.placeholder.key;
  placeholderWord.textContent = t(ARTIFACT_LABELS.placeholder.key, ARTIFACT_LABELS.placeholder.word);
  const placeholderOpen = artifactWordButton("btn--primary artifact-preview-open", ARTIFACT_ACTIONS.find((row) => row.action === "open"));
  placeholder.append(placeholderWord, placeholderOpen);
  preview.append(md, img, digest, text, none, placeholder, truncated);

  // 세컨드 브레인의 이음(2026-11-10): 이 아티팩트를 말하는 지식 페이지들 — 누르면 그 페이지가 문서 탭으로 열린다.
  const cited = document.createElement("section");
  cited.className = "artifact-cited";
  cited.hidden = true;
  const citedHead = document.createElement("p");
  citedHead.className = "artifact-cited-head";
  const citedList = document.createElement("div");
  citedList.className = "artifact-cited-list";
  cited.append(citedHead, citedList);

  // 작업별 탭의 읽는 칸: 제목 아래에 그 작업의 묶음(빠진 것 · 증거 · 전후 비교 · 페이지)이 선다.
  detail.append(bar, facts, title, cited, buildArtifactBundle(), outline, preview, writing);
  // 흐름에서 연 읽기(t-68458): 머리의 「어느 걸음의 무엇」과 상태, 제목 위의 그 과업 한 줄.
  buildArtifactFlowReader(bar, detail);
  drawer.append(empty, detail);
  return drawer;
}

/* ---- 손 매기 (판마다 한 번) --------------------------------------------- */

function wireArtifactsView(view) {
  if (view._artifactsWired) return;
  view._artifactsWired = true;
  const menu = view.querySelector(".artifacts-new-menu");
  view.querySelector(".artifacts-new").addEventListener("click", () => openArtifactNewMenu(view));
  // 바깥 누름은 초점을 두고 닫고, Esc는 단추로 초점을 돌린다 — 단추 자체는 토글이다.
  dismissable(menu, (event) => closeArtifactNewMenu(view, { refocus: !event }), view.querySelector(".artifacts-new"));
  menu.addEventListener("click", (event) => {
    const item = event.target.closest('[role="menuitem"]');
    if (!item) return;
    closeArtifactNewMenu(view, { refocus: false });
    if (item.dataset.surface) openArtifactStudio(view, item.dataset.surface);
    else void draftNewArtifact(view.querySelector(".artifacts-new"));
  });
  menu.addEventListener("keydown", (event) => {
    if (event.isComposing || event.key === "Process" || event.keyCode === 229) return;
    const items = artifactNewMenuItems(view);
    const at = items.indexOf(document.activeElement);
    const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[event.key];
    if (next !== undefined) {
      event.preventDefault();
      items[((next % items.length) + items.length) % items.length]?.focus();
    } else if (event.key === "Tab") {
      closeArtifactNewMenu(view, { refocus: false });
    }
  });
  view.querySelector(".artifacts-studio-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void sendArtifactStudio(view);
  });
  view.querySelector(".artifacts-studio-form").addEventListener("input", () => {
    invalidateArtifactStudio(view);
    paintArtifactStudio(view);
  });
  view.querySelector(".artifacts-studio-form").addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeArtifactStudio(view);
    }
  });
  view.querySelector(".artifacts-studio-close").addEventListener("click", () => closeArtifactStudio(view));
  const query = view.querySelector(".artifacts-query");
  query.addEventListener("input", () => {
    artifactFilter.query = query.value;
    artifactBodyMatches = null;
    clearTimeout(artifactSearchTimer);
    artifactSearchTimer = setTimeout(() => {
      applyArtifactFilter();
      paintArtifactCards(view);
      paintArtifactHead(view);
      paintArtifactFlow(view);
      paintArtifactDrawer(view);
      // 작업별 탭에서 검색어는 작업의 줄에게 묻는다 — 런타임이 답한다.
      void refreshArtifactTasks(view);
    }, artifactTuning(view).searchDebounce);
  });
  query.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    void searchArtifactBodies(view);
  });
  const tabs = view.querySelector(".artifacts-tabs");
  tabs.addEventListener("click", (event) => {
    const button = event.target.closest("[data-artifact-tab]");
    if (!button || button.dataset.artifactTab === artifactFilter.tab) return;
    artifactTabPicked = true;
    artifactFilter.tab = button.dataset.artifactTab;
    changeArtifactFilter(view);
  });
  // 탭 목록의 화살표 — 선 탭 사이를 돌며 고른다(WAI-ARIA 탭의 자동 선택).
  tabs.addEventListener("keydown", (event) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (step === undefined) return;
    event.preventDefault();
    const shown = [...tabs.querySelectorAll("[data-artifact-tab]")].filter((one) => !one.hidden);
    const at = shown.findIndex((one) => one.dataset.artifactTab === artifactFilter.tab);
    const next = shown[(at + step + shown.length) % shown.length];
    artifactTabPicked = true;
    artifactFilter.tab = next.dataset.artifactTab;
    changeArtifactFilter(view);
    next.focus();
  });
  for (const select of view.querySelectorAll("[data-artifact-pick]")) {
    select.addEventListener("change", () => {
      const pick = select.dataset.artifactPick;
      // 작업 고르개는 출처 거르개를 쓴다 — 카드의 작업 칩과 한 문이다.
      if (pick === "task") {
        filterArtifactsByTask(view, select.value);
        return;
      }
      // 빈 칸은 「전체」다: 기간은 `all`, 에이전트는 좁히지 않음.
      artifactFilter[pick] = select.value === "" ? (pick === "period" ? "all" : null) : select.value;
      changeArtifactFilter(view);
    });
  }
  // 프로젝트 띠 — 칸을 누르면 그 프로젝트의 것만 선다. 화살표는 칸 사이를 돌며 고른다(WAI-ARIA 라디오 그룹).
  const strip = view.querySelector(".artifacts-projects");
  strip.addEventListener("click", (event) => {
    const chip = event.target.closest("[data-project]");
    if (chip) pickArtifactProject(view, chip.dataset.project);
  });
  strip.addEventListener("keydown", (event) => {
    const chips = [...strip.querySelectorAll("[data-project]")];
    const at = chips.indexOf(document.activeElement);
    if (at < 0) return;
    const next = { ArrowRight: at + 1, ArrowDown: at + 1, ArrowLeft: at - 1, ArrowUp: at - 1, Home: 0, End: chips.length - 1 }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const chip = chips[(next + chips.length) % chips.length];
    pickArtifactProject(view, chip.dataset.project);
    chip.focus();
  });
  view.querySelector(".artifacts-unseen-clear").addEventListener("click", clearArtifactUnseen);
  view.querySelector(".artifacts-missing-toggle").addEventListener("click", () => {
    artifactFilter.showMissing = !artifactFilter.showMissing;
    changeArtifactFilter(view);
    // 숨긴 행은 창에 없다: 보려면 싣고 오고, 다시 숨기면 싣지 않은 답으로 돌아간다. 표 상한에
    // 잘린 창은 `changeArtifactFilter`가 이미 물었다.
    if (!artifactListing.filtered) void refreshArtifacts();
  });
  view.querySelector(".artifacts-unlinked-show").addEventListener("click", () => {
    filterArtifactsByTask(view, ARTIFACT_TASK_UNLINKED);
  });
  view.querySelector(".artifacts-origin-clear").addEventListener("click", () => {
    artifactFilter.origin = null;
    changeArtifactFilter(view);
  });
  view.querySelector(".artifacts-refresh").addEventListener("click", async () => {
    artifactAskedAt = 0;
    // 다시 읽기는 전사도 다시 읽는다(t-3233 §2): 부팅이 도는 같은 유계·증분
    // 길을 사람의 청으로 한 번 더. 답이 오면 카탈로그가 `artifacts:changed`로
    // 말하니 여기서는 목록만 청한다.
    await invoke("artifact_import_transcripts").catch(() => {});
    void refreshArtifacts();
  });
  const grid = view.querySelector(".artifacts-grid");
  grid.addEventListener("scroll", () => paintArtifactCards(view), { passive: true });
  grid.addEventListener("click", (event) => {
    // 카드의 작업 칩은 그 작업으로 거른다 — 카드를 고르는 누름이 아니다.
    const chip = event.target.closest(".artifact-card-task");
    if (chip?.dataset.task) {
      filterArtifactsByTask(view, chip.dataset.task);
      return;
    }
    const card = event.target.closest(".artifact-card");
    if (!card) return;
    selectArtifact(view, card.dataset.id);
  });
  grid.addEventListener("dblclick", (event) => {
    if (event.target.closest(".artifact-card-task")) return;
    const card = event.target.closest(".artifact-card");
    if (card) void artifactAction(view, "open", card.dataset.id);
  });
  // 썸네일 큐는 스크롤에 맞춰 다시 청한다 — 보이는 카드만이라 `paintArtifactCards`가
  // 옷을 입힐 때 청하고, 그 사이 사라진 카드는 펌프가 건너뛴다.
  grid.addEventListener("keydown", (event) => {
    const at = artifactOrder.indexOf(artifactSelectedId);
    const step = { ArrowDown: 1, ArrowUp: -1, ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (step !== undefined) {
      event.preventDefault();
      const vertical = event.key === "ArrowDown" || event.key === "ArrowUp";
      const next = at < 0
        ? 0
        : vertical ? artifactVerticalStep(view, at, step) : Math.min(artifactOrder.length - 1, Math.max(0, at + step));
      if (artifactOrder[next]) selectArtifact(view, artifactOrder[next], { reveal: true });
      return;
    }
    if (event.key === "Enter" && artifactSelectedId) {
      event.preventDefault();
      // 누른 채 반복되는 Enter는 새 몸짓이 아니다.
      if (!event.repeat) void artifactAction(view, "open", artifactSelectedId);
    } else if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "c" && artifactSelectedId) {
      event.preventDefault();
      void artifactAction(view, "copy", artifactSelectedId);
    } else if ((event.key === "Delete" || event.key === "Backspace") && artifactSelectedId) {
      event.preventDefault();
      void artifactAction(view, "delete", artifactSelectedId);
    }
  });
  view.querySelector(".artifact-origin-links").addEventListener("click", (event) => {
    const button = event.target.closest("[data-artifact-jump]");
    if (button && artifactSelectedId) void jumpFromArtifact(button.dataset.artifactJump, artifactSelectedId);
  });
  view.querySelector(".artifact-actions").addEventListener("click", (event) => {
    const button = event.target.closest("[data-artifact-action]");
    if (button && artifactSelectedId) void artifactAction(view, button.dataset.artifactAction, artifactSelectedId);
  });
  wireArtifactDrawer(view);
  wireArtifactGrip(view);
  wireArtifactTasks(view);
  wireArtifactFlow(view);
  // 빈 화면의 단추: 검색이 비웠으면 검색을 지우고, 정말 비었으면 「새로 만들기」 메뉴를 연다.
  view.querySelector(".artifacts-empty-act").addEventListener("click", (event) => {
    if (event.currentTarget.dataset.act === "clear") {
      const query = view.querySelector(".artifacts-query");
      query.value = "";
      query.dispatchEvent(new Event("input", { bubbles: true }));
      query.focus({ preventScroll: true });
    } else {
      openArtifactNewMenu(view);
    }
  });
  // 판의 폭이 열의 수다: 관찰자 하나가 다시 앉힌다. 서랍의 폭이 바뀌면 글이 다시 접히므로
  // 재어 둔 머리말의 자리도 버린다 — 다음 스크롤이 한 번 다시 잰다.
  if (typeof ResizeObserver === "function") {
    const drawer = view.querySelector(".artifacts-drawer");
    const tasks = view.querySelector(".artifacts-tasks");
    const observer = new ResizeObserver((entries) => {
      const resized = (node) => entries.some((entry) => entry.target === node);
      if (resized(drawer)) {
        drawer.querySelector(".artifact-outline")._tops = null;
        noteArtifactGripValue(view, entries.find((entry) => entry.target === drawer));
      }
      // 티어는 판의 폭이다 — 작업을 연 동안에는 목록이 띠라 폭이 그대로이므로, 읽는 칸이 달라져도 다시 잰다.
      paintArtifactTier(view);
      if (view.hidden) return;
      if (resized(grid)) {
        // 폭이 바뀐 격자에 드러내 달라던 카드가 있으면 그 카드가 보이게 다시 옮긴다 — 한 번만.
        if (artifactRevealPending !== null && artifactRevealPending === artifactSelectedId) {
          const id = artifactRevealPending;
          artifactRevealPending = null;
          revealArtifactCard(view, id);
        } else {
          paintArtifactCards(view);
        }
      }
      if (resized(tasks)) paintArtifactTaskRows(view);
    });
    observer.observe(grid);
    observer.observe(tasks);
    observer.observe(drawer);
  }
}

/* 서랍의 손 — 머리의 칩과 고르개, 「세부 정보」, 목차, 원문. 판마다 한 번 맨다. */
function wireArtifactDrawer(view) {
  const drawer = view.querySelector(".artifacts-drawer");
  drawer.querySelector(".artifact-detail-task").addEventListener("click", (event) => {
    const task = event.currentTarget.dataset.task;
    if (task) filterArtifactsByTask(view, task);
  });
  drawer.querySelector(".artifact-detail-attempts").addEventListener("change", (event) => {
    if (artifactRows.has(event.currentTarget.value)) selectArtifact(view, event.currentTarget.value, { reveal: true });
  });
  drawer.querySelector(".artifact-detail-back").addEventListener("click", () => {
    // 넓게 읽기의 「목록」은 접은 목록을 다시 편다(2026-11-06).
    if (view.classList.contains("is-reading-wide")) {
      setArtifactReadingWide(view, false);
      return;
    }
    // 흐름에서 연 읽기는 흐름으로 돌아간다 — 읽는 칸이 흐름을 덮는 좁은 판(t-68458).
    const flow = artifactFilter.tab === ARTIFACT_FLOW_TAB;
    if (flow) closeArtifactFlowReading();
    else closeArtifactTask();
    paintArtifactTasks(view);
    paintArtifactFlow(view);
    paintArtifactDrawer(view);
    view.querySelector(flow ? ".artifact-flow-list" : ".artifacts-tasks").focus({ preventScroll: true });
  });
  drawer.querySelector(".artifact-detail-open").addEventListener("click", () => {
    if (artifactSelectedId) void artifactAction(view, "open", artifactSelectedId);
  });
  // 지식 페이지 하나를 문서 탭으로 연다 — 볼트의 파일이고, 여는 길은 지식 그래프의 것과 같다.
  drawer.querySelector(".artifact-cited-list").addEventListener("click", (event) => {
    const page = event.target.closest("[data-cited-path]");
    if (page) openFile(page.dataset.citedPath).catch((error) => showError(String(error)));
  });
  // 머리의 조용한 행동 셋과 그림 자리의 「열기」, 눌러서 여는 페이지 그림(2026-11-06).
  drawer.querySelector(".artifact-detail-wide").addEventListener("click", () => {
    setArtifactReadingWide(view, !artifactReader.wide);
  });
  for (const [selector, action] of [
    [".artifact-detail-reveal", "reveal"],
    [".artifact-detail-copy", "copy"],
    [".artifact-preview-open", "open"],
  ]) {
    drawer.querySelector(selector).addEventListener("click", () => {
      if (artifactSelectedId) void artifactAction(view, action, artifactSelectedId);
    });
  }
  drawer.querySelector(".artifact-preview-image").addEventListener("click", (event) => {
    if (event.currentTarget.classList.contains("is-openable") && artifactSelectedId) {
      void artifactAction(view, "open", artifactSelectedId);
    }
  });
  // 넓게 읽기는 Esc로 돌아간다 — 초점은 그 단추로.
  drawer.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || !view.classList.contains("is-reading-wide")) return;
    event.preventDefault();
    setArtifactReadingWide(view, false);
    drawer.querySelector(".artifact-detail-wide").focus({ preventScroll: true });
  });
  const more = drawer.querySelector(".artifact-detail-more");
  more.addEventListener("click", () => {
    const open = more.getAttribute("aria-expanded") !== "true";
    more.setAttribute("aria-expanded", open ? "true" : "false");
    drawer.querySelector(".artifact-detail-facts").hidden = !open;
    // 접힌 구역이 열리고 닫히면 그 아래 머리말의 자리가 움직인다.
    drawer.querySelector(".artifact-outline")._tops = null;
  });
  const outline = drawer.querySelector(".artifact-outline");
  outline.querySelector(".artifact-outline-toggle").addEventListener("click", () => {
    setArtifactOutlineOpen(outline, outline.querySelector(".artifact-outline-list").hidden);
  });
  outline.querySelector(".artifact-outline-list").addEventListener("click", (event) => {
    const jump = event.target.closest("button[data-at]");
    if (!jump || !outline._heads) return;
    // 뛴다, 미끄러지지 않는다: 긴 보고서에서 제자리를 찾는 일은 움직임이 아니라 도착이다
    // (움직임 줄이기 설정과도 같은 답이다).
    const top = artifactOutlineTops(drawer, outline)[Number(jump.dataset.at)] ?? 0;
    drawer.scrollTop = Math.max(0, top - artifactTuning(view).outlineOffset + 1);
    // 뛴 것도 내려 읽은 것이다 — 스크롤 사건은 다음 프레임에야 오므로 깃발은 지금 올린다(t-134792).
    drawer._scrolled = true;
    // 넓게 읽기의 목차 열은 늘 펼쳐져 있다 — 뛴 뒤에도 접지 않는다.
    if (!view.classList.contains("is-reading-wide")) setArtifactOutlineOpen(outline, false);
    noteArtifactOutlinePlace(view);
  });
  // 늦게 온 그림이 본문의 높이를 바꾸면 그 아래 머리말의 자리도 움직인다. 서랍의 크기는 그대로라 크기 관찰자는 모르므로, 그림의
  // 높이 통지(`mmd-landed`)에서 재어 둔 자리를 버린다 — 다음 점프 · 스크롤이 한 번 다시 잰다(t-134792).
  drawer.addEventListener("mmd-landed", () => {
    outline._tops = null;
  });
  // 읽는 자리의 머리말 — 스크롤마다가 아니라 프레임에 한 번, 재어 둔 자리에서.
  drawer.addEventListener("scroll", () => {
    // 서랍이 움직였다 — 다른 카드로 옮길 때 맨 위로 돌릴 일이 있는지를 레이아웃을 읽지 않고 깃발 하나로 안다(t-134792).
    drawer._scrolled = true;
    if (drawer._outlineFrame) return;
    drawer._outlineFrame = requestAnimationFrame(() => {
      drawer._outlineFrame = 0;
      noteArtifactOutlinePlace(view);
    });
  }, { passive: true });
  // 원문은 펼칠 때에야 그 자리에 놓는다 — 접힌 채로는 큰 글을 DOM에 두지 않는다.
  const raw = drawer.querySelector(".artifact-digest-raw");
  raw.addEventListener("toggle", () => {
    const pre = raw.querySelector(".artifact-digest-raw-text");
    // 펼친 원문도 읽는 칸의 원문처럼 한 조각씩 선다(t-134792). 접으면 남은 조각도 멈춘다.
    if (raw.open) layArtifactText(view, pre, raw._text ?? "");
    else {
      pre._landing = null;
      pre.textContent = "";
    }
  });
}

/* 손잡이의 손(2026-11-06) — 끄는 동안은 판에 폭만 적고, 놓을 때 기억한다. 폭은 서랍의 최소에서 목록이
 * 카드 한 열을 남기는 데까지다. 키보드는 ←가 서랍을 넓히고 →가 좁힌다(손잡이가 그쪽으로 간다). */
function wireArtifactGrip(view) {
  const grip = view.querySelector(".artifacts-grip");
  const body = view.querySelector(".artifacts-body");
  const drawer = view.querySelector(".artifacts-drawer");
  const bounds = () => {
    const tuning = artifactTuning(view);
    return { least: tuning.drawerMin, most: Math.max(tuning.drawerMin, body.clientWidth - tuning.listMin) };
  };
  const hold = (width) => {
    const { least, most } = bounds();
    artifactReader.width = Math.round(Math.min(most, Math.max(least, width)));
    paintArtifactReaderWidth(view);
    grip.setAttribute("aria-valuemin", String(least));
    grip.setAttribute("aria-valuemax", String(Math.round(most)));
    grip.setAttribute("aria-valuenow", String(artifactReader.width));
  };
  grip.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    grip.setPointerCapture(event.pointerId);
    grip.classList.add("is-dragging");
    const startX = event.clientX;
    const startWidth = drawer.getBoundingClientRect().width;
    const move = (moved) => hold(startWidth + (startX - moved.clientX));
    const end = () => {
      grip.classList.remove("is-dragging");
      grip.removeEventListener("pointermove", move);
      grip.removeEventListener("pointerup", end);
      grip.removeEventListener("pointercancel", end);
      keepArtifactReader();
    };
    grip.addEventListener("pointermove", move);
    grip.addEventListener("pointerup", end);
    grip.addEventListener("pointercancel", end);
  });
  grip.addEventListener("dblclick", () => {
    artifactReader.width = null;
    paintArtifactReaderWidth(view);
    grip.removeAttribute("aria-valuenow");
    keepArtifactReader();
  });
  grip.addEventListener("keydown", (event) => {
    const width = drawer.getBoundingClientRect().width;
    const step = artifactTuning(view).gripStep;
    const { least, most } = bounds();
    const next = { ArrowLeft: width + step, ArrowRight: width - step, Home: least, End: most }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    hold(next);
    keepArtifactReader();
  });
}

/* 손잡이의 값 — 관찰자가 잰 서랍의 폭과 그 범위(배치를 다시 시키지 않는다: 관찰자의 답을 읽는다). */
function noteArtifactGripValue(view, entry) {
  const grip = view.querySelector(".artifacts-grip");
  const width = Math.round(entry?.borderBoxSize?.[0]?.inlineSize ?? entry?.contentRect?.width ?? 0);
  if (width <= 0) return;
  const tuning = artifactTuning(view);
  writeAttribute(grip, "aria-valuenow", String(width));
  writeAttribute(grip, "aria-valuemin", String(tuning.drawerMin));
  writeAttribute(grip, "aria-valuemax", String(Math.max(width, Math.round(view.querySelector(".artifacts-body").clientWidth - tuning.listMin))));
}

/* 끈 폭을 판에 적는다 — 바뀐 때에만(같은 값을 다시 쓰는 것도 쓰기다). CSS의 `--artifact-drawer-held`가 판의
 * 반 대신 이긴다. */
function paintArtifactReaderWidth(view) {
  const held = artifactReader.width === null ? "" : `${artifactReader.width}px`;
  if (view._artifactHeld === held) return;
  view._artifactHeld = held;
  if (held === "") view.style.removeProperty("--artifact-drawer-held");
  else view.style.setProperty("--artifact-drawer-held", held);
}

/* 넓게 읽기를 켜고 끈다 — 고른 것은 기억하고, 목록이 접히고 펴진 폭으로 목차를 다시 잰다. */
function setArtifactReadingWide(view, on) {
  artifactReader.wide = on;
  keepArtifactReader();
  paintArtifactReading(view);
  const drawer = view.querySelector(".artifacts-drawer");
  const md = drawer.querySelector(".artifact-preview-md");
  paintArtifactOutline(view, md.hidden ? null : md);
}

/* 넓게 읽기가 서는 때: 사람이 켰고, 서랍이 무엇을 읽고 있고, 작업별 탭이 아닐 때(그 탭은 띠와 읽는 칸이
 * 이미 판을 나눈다). 흐름에서는 칩으로 연 읽기가 선 동안만. */
function paintArtifactReading(view) {
  const row = artifactSelectedId ? artifactRows.get(artifactSelectedId) : null;
  const reading = Boolean(row)
    && artifactFilter.tab !== ARTIFACT_TASKS_TAB
    && (artifactFilter.tab !== ARTIFACT_FLOW_TAB || artifactFlowReading !== null);
  const wide = artifactReader.wide && reading;
  if (view.classList.contains("is-reading-wide") !== wide) view.classList.toggle("is-reading-wide", wide);
  writeAttribute(view.querySelector(".artifact-detail-wide"), "aria-pressed", artifactReader.wide ? "true" : "false");
  const strip = view.querySelector(".artifacts-drawer .artifact-outline");
  if (wide && !strip.hidden && strip.querySelector(".artifact-outline-list").hidden) setArtifactOutlineOpen(strip, true);
}

/* ---- 그리기 ----------------------------------------------------------- */

function paintArtifactsView(tab = artifactsTab()) {
  if (!tab) return;
  const view = docHost(tab.pane, ARTIFACTS_TAB.kind);
  wireArtifactsView(view);
  paintWorkbenchNavigation(view, "artifacts");
  paintArtifactReaderWidth(view);
  applyArtifactFilter();
  const trouble = view.querySelector(".artifacts-error");
  trouble.hidden = artifactError === null;
  trouble.textContent = artifactError ?? "";
  paintArtifactTier(view);
  paintArtifactHead(view);
  paintArtifactTasks(view);
  paintArtifactFlow(view);
  paintArtifactCards(view);
  paintArtifactDrawer(view);
}

/* 티어는 판의 폭이지 창의 폭이 아니다 — 지식 그래프와 같은 이유, 같은 기구.
 * 값은 컨테이너의 커스텀 속성으로도 적어, 서랍의 자세는 CSS의 `@container
 * style()` 질의가 고른다(숫자는 여전히 토큰 한 곳). */
function paintArtifactTier(view) {
  const tuning = artifactTuning(view);
  const body = view.querySelector(".artifacts-body");
  const width = body.clientWidth || view.clientWidth;
  const tier = width >= tuning.tierWide ? "wide" : width >= tuning.tierCompact ? "middle" : "compact";
  for (const name of ["wide", "middle", "compact"]) view.classList.toggle(`is-tier-${name}`, tier === name);
  // 증거의 열은 판이 이만큼 넓을 때만 읽는 칸 옆에 선다 — 좁으면 머리 아래의 띠다.
  view.classList.toggle("is-rail", width >= tuning.tierRail);
  body.style.setProperty("--artifact-tier", tier);
}

/* 작업 고르개가 서 있고 이 거르개의 작업을 골라 둔 상태인가 — 그러면 칩의 글은 고르개가 이미 말한다.
 * 작업별 탭에서는 고르개가 숨는다(칩이 유일한 이름이다). */
function artifactOriginSaidByPicker(view, origin) {
  if (origin.field !== "task") return false;
  const pick = view.querySelector('[data-artifact-pick="task"]');
  return !pick.parentElement.hidden && pick.value === (origin.value === "" ? ARTIFACT_TASK_UNLINKED : origin.value);
}

function paintArtifactHead(view) {
  paintArtifactStudio(view);
  const shownTabs = new Set(artifactVisibleTabs().map((row) => row.tab));
  for (const button of view.querySelectorAll("[data-artifact-tab]")) {
    const tab = button.dataset.artifactTab;
    const on = tab === artifactTabRow(artifactFilter.tab).tab;
    button.hidden = !shownTabs.has(tab) && !on;
    button.setAttribute("aria-selected", on ? "true" : "false");
    button.tabIndex = on ? 0 : -1;
    // 흐름의 탭은 수를 달지 않고, 흐름이 선 동안은 다른 탭도 수를 접는다 — 첫 화면의 수는 묶음의
    // 머리에만 선다(t-68458).
    const count = button.querySelector(".artifacts-tab-count");
    writeTextContent(count, tab === ARTIFACT_FLOW_TAB ? "" : String(artifactTabCounts.get(tab) ?? 0));
    // 0은 보이지 않는다(2026-11-06) — 탭은 서 있고 수만 물러난다.
    writeHidden(count, artifactFilter.tab === ARTIFACT_FLOW_TAB || count.textContent === "0");
  }
  paintArtifactPicks(view);
  paintArtifactProjects(view);
  paintArtifactUnseenClear(view);
  const flow = artifactFilter.tab === ARTIFACT_FLOW_TAB;
  // 작업의 고르개는 종류의 탭의 것이다 — 과업별 탭과 흐름에서는 줄을 고르는 것이 곧 그 고르기다. 기간은
  // 흐름의 묶음이 이미 말한다.
  view.querySelector('[data-artifact-pick="task"]').parentElement.hidden = artifactTabReadsTask();
  view.querySelector('[data-artifact-pick="period"]').parentElement.hidden = flow;
  const query = view.querySelector(".artifacts-query");
  const search = flow ? ARTIFACT_FLOW_SEARCH : ARTIFACT_SEARCH;
  if (query.dataset.i18nPlaceholder !== search.key) {
    query.dataset.i18nPlaceholder = search.key;
    query.dataset.i18nAria = search.key;
    query.placeholder = t(search.key, search.word);
    query.setAttribute("aria-label", t(search.key, search.word));
  }
  const missing = view.querySelector(".artifacts-missing");
  missing.hidden = artifactMissingCount === 0;
  if (artifactMissingCount > 0) {
    const shown = artifactFilter.showMissing;
    missing.querySelector(".artifacts-missing-word").textContent = shown
      ? t("artifacts.missing.shown", "사라진 파일 {{n}}행 보는 중", { n: artifactMissingCount })
      : t("artifacts.missing.hidden", "사라진 파일 {{n}}행 숨김", { n: artifactMissingCount });
    missing.querySelector(".artifacts-missing-toggle").textContent = shown
      ? t("artifacts.missing.hide", "숨기기")
      : t("artifacts.missing.show", "보기");
  }
  paintArtifactEmptied(view);
  // 받을 에이전트는 사람이 고른다(t-3952) — 「보낼 곳」 고르개가 도는 판과 새
  // 에이전트를 함께 내놓으니, 판이 없어도 이 손은 선다.
  view.querySelector(".artifacts-new").disabled = false;
  const chip = view.querySelector(".artifacts-origin-chip");
  const clear = view.querySelector(".artifacts-origin-clear");
  const origin = artifactFilter.origin;
  // 작업 고르개가 그 작업을 이미 고르고 서 있으면 칩의 글은 되풀이다 — 칩은 숨기고 ✕만 남긴다.
  chip.hidden = !origin || artifactOriginSaidByPicker(view, origin);
  clear.hidden = !origin;
  const clearWord = ARTIFACT_CLEAR_WORDS[origin?.field === "task" ? "task" : "origin"];
  clear.dataset.i18nAria = clearWord.key;
  clear.setAttribute("aria-label", t(clearWord.key, clearWord.word));
  clear.dataset.tip = clear.getAttribute("aria-label");
  if (origin) {
    const field = ARTIFACT_ORIGIN_FIELDS.find((row) => row.field === origin.field);
    const fieldWord = field ? t(field.key, field.word) : origin.field;
    chip.textContent = t("artifacts.filterOrigin", "{{field}}: {{name}}", {
      field: fieldWord,
      name: origin.label ?? origin.value,
    });
  }
  // 수는 탭이 말한다. 머리의 이 자리는 표 상한이 답을 잘랐을 때만 그 사실을 말한다.
  const stat = view.querySelector(".artifacts-stat");
  stat.hidden = !artifactListing.truncated;
  stat.textContent = artifactListing.truncated
    ? t("artifacts.countOf", "{{shown}} / {{n}}개", { shown: artifactOrder.length, n: artifactListing.total })
      + ` · ${t("artifacts.truncated", "표 상한까지만")}`
    : "";
}

/* 작업 거르개가 이 탭을 비웠는가 — 그 작업의 것이 이 탭에 하나도 없다. */
function artifactEmptiedByTask() {
  const origin = artifactFilter.origin;
  // 작업별 탭은 작업을 거르지 않는다 — 카드가 없는 것은 그 탭의 모양이지 비운 것이 아니다.
  return !artifactTabReadsTask() && origin?.field === "task" && origin.value !== ""
    && artifactOrder.length === 0 && artifactError === null;
}

/* 비운 탭의 한 줄: 빈 목록 대신, 이 탭에서 어느 작업에도 연결 안 된 것이 몇인지와 「보기」. */
function paintArtifactEmptied(view) {
  const line = view.querySelector(".artifacts-unlinked");
  const emptied = artifactEmptiedByTask();
  line.hidden = !emptied;
  if (!emptied) return;
  const tab = artifactTabRow(artifactFilter.tab);
  const n = artifactUnlinkedCounts.get(tab.tab) ?? 0;
  writeTextContent(line.querySelector(".artifacts-unlinked-word"), t(
    "artifacts.task.emptied",
    "이 작업에 연결된 {{kind}} 0 · 작업에 연결 안 된 것 {{n}}",
    { kind: t(tab.key, tab.word), n: artifactCountWord(n) },
  ));
  line.querySelector(".artifacts-unlinked-show").hidden = n === 0;
}

/* 고르개 셋의 칸을 다시 채운다 — 값이 바뀐 칸만. 고른 것이 목록에서 빠졌으면
 * (다시 읽기가 그 프로젝트의 행을 다 지웠다) 그 칸은 제 이름으로 남는다. */
function paintArtifactPicks(view) {
  const everything = t(ARTIFACT_PICK_ALL.key, ARTIFACT_PICK_ALL.word);
  const fill = (select, options, value) => fillArtifactSelect(select, [["", everything], ...options], value);
  const origin = artifactFilter.origin;
  // 작업의 칸은 그 목록이 움직인 때에만 짓는다: 작업을 다시 셌거나, 로케일이 바뀌었거나, 든 행에
  // 없는 작업으로 거르는 중일 때. 그 밖의 그리기는 고른 값만 맞춘다.
  const tasks = view.querySelector('[data-artifact-pick="task"]');
  const picked = origin?.field === "task" ? (origin.value === "" ? ARTIFACT_TASK_UNLINKED : origin.value) : "";
  const stranger = picked !== "" && picked !== ARTIFACT_TASK_UNLINKED && !artifactTaskChoices.some((seat) => seat.task === picked) ? picked : "";
  const listed = [artifactTaskIndexGeneration, artifactLocaleCode(), stranger].join("\n");
  if (tasks._listed !== listed) {
    tasks._listed = listed;
    fill(tasks, artifactTaskOptions(), picked);
  } else if (tasks.value !== picked) {
    tasks.value = picked;
  }
  fill(
    view.querySelector('[data-artifact-pick="agent"]'),
    artifactAgentChoices().map((agent) => [agent, agentName(agent)]),
    artifactFilter.agent,
  );
  fill(
    view.querySelector('[data-artifact-pick="period"]'),
    ARTIFACT_PERIODS.slice(0, 2).map((row) => [row.period, t(row.key, row.word)]),
    artifactFilter.period === "all" ? "" : artifactFilter.period,
  );
}

/* 프로젝트 띠에 설 칸(2026-11-10) — 차례는 전체 → 지금 보는 프로젝트 → 창이 아는 프로젝트(수가 많은 것부터) →
 * 창이 모르는 곳 몇 → 프로젝트 없음. 종류의 탭에서는 칸마다 그 탭에 설 행의 수를 달고, 행이 없는 칸은 서지
 * 않는다(지금 보는 프로젝트와 고른 칸은 0이어도 선다). 흐름은 프로젝트 하나의 것이라 「전체」와 「프로젝트 없음」이
 * 없고, 흐름과 과업별은 수를 달지 않는다 — 그 수는 행의 수가 아니다. */
const ARTIFACT_PROJECT_STRAYS_MAX = 4;

function artifactProjectStrip() {
  const tab = artifactTabRow(artifactFilter.tab);
  const flow = tab.tab === ARTIFACT_FLOW_TAB;
  const counted = tab.kinds.length > 0;
  const countOf = (value) => (counted ? artifactPlaceCounts.get(value)?.get(tab.tab) ?? 0 : null);
  const viewed = artifactViewedProject()?.value ?? null;
  const picked = (flow ? artifactFlowProject() : artifactPickedProject())?.value ?? ARTIFACT_ALL_PROJECTS;
  const known = new Set(projects.map((one) => one.path));
  const seats = artifactProjects.map((choice) => ({
    value: choice.value, label: choice.label, n: countOf(choice.value), known: known.has(choice.value),
  }));
  // 지금 보는 프로젝트는 카탈로그가 아직 답하지 않았어도 선다.
  const here = artifactViewedProject();
  if (here && !seats.some((seat) => seat.value === here.value)) seats.push({ value: here.value, label: here.label, n: countOf(here.value), known: true });
  const rank = (seat) => (seat.value === viewed ? 0 : seat.known ? 1 : 2);
  seats.sort((a, b) => (rank(a) - rank(b)) || ((b.n ?? 0) - (a.n ?? 0)) || a.label.localeCompare(b.label));
  let strays = 0;
  const rows = seats.filter((seat) => {
    if (seat.value === viewed || seat.value === picked) return true;
    if (seat.known) return !counted || seat.n > 0;
    if (!counted || seat.n === 0) return false;
    strays += 1;
    return strays <= ARTIFACT_PROJECT_STRAYS_MAX;
  });
  if (!flow) {
    const total = counted ? [...artifactPlaceCounts.values()].reduce((sum, held) => sum + (held.get(tab.tab) ?? 0), 0) : null;
    rows.unshift({ value: ARTIFACT_ALL_PROJECTS, label: t(ARTIFACT_PICK_ALL.key, ARTIFACT_PICK_ALL.word), n: total });
    const none = countOf(ARTIFACT_NO_PROJECT);
    if (picked === ARTIFACT_NO_PROJECT || (counted && none > 0)) {
      rows.push({ value: ARTIFACT_NO_PROJECT, label: t(ARTIFACT_NO_PROJECT_WORD.key, ARTIFACT_NO_PROJECT_WORD.word), n: none });
    }
  }
  return { rows, picked, viewed };
}

function makeArtifactProjectChip(value) {
  const chip = document.createElement("button");
  chip.type = "button";
  chip.className = "artifacts-project-chip";
  chip.setAttribute("role", "radio");
  chip.dataset.project = value;
  const here = document.createElement("span");
  here.className = "artifacts-project-chip-here";
  here.setAttribute("aria-hidden", "true");
  here.innerHTML = icon("folder");
  const name = document.createElement("span");
  name.className = "artifacts-project-chip-name";
  const count = document.createElement("span");
  count.className = "artifacts-project-chip-count";
  chip.append(here, name, count);
  chip._name = name;
  chip._count = count;
  return chip;
}

/* 띠를 그린다 — 칸은 값마다 한 번 짓고 제자리에서 갈아입는다: 누른 칸이 다시 지어지면 키보드의 초점이 떨어진다.
 * 지금 보는 프로젝트의 칸은 점 하나를 달고(`is-viewed`), 풍선이 그것이 사이드바의 프로젝트인지 말한다. */
function paintArtifactProjects(view) {
  const strip = view.querySelector(".artifacts-projects");
  const { rows, picked, viewed } = artifactProjectStrip();
  const held = strip._chips ?? (strip._chips = new Map());
  const wanted = new Set(rows.map((row) => row.value));
  for (const [value, chip] of held) {
    if (wanted.has(value)) continue;
    chip.remove();
    held.delete(value);
  }
  const here = projects.find((one) => one.path === viewed) ?? null;
  rows.forEach((row, at) => {
    let chip = held.get(row.value);
    if (!chip) {
      chip = makeArtifactProjectChip(row.value);
      held.set(row.value, chip);
    }
    if (strip.children[at] !== chip) strip.insertBefore(chip, strip.children[at] ?? null);
    const on = row.value === picked;
    writeTextContent(chip._name, row.label);
    writeTextContent(chip._count, row.n === null ? "" : String(row.n));
    writeHidden(chip._count, row.n === null);
    writeAttribute(chip, "aria-checked", on ? "true" : "false");
    if (chip.tabIndex !== (on ? 0 : -1)) chip.tabIndex = on ? 0 : -1;
    const isViewed = row.value === viewed;
    if (chip.classList.contains("is-viewed") !== isViewed) chip.classList.toggle("is-viewed", isViewed);
    const tip = isViewed
      ? t("artifacts.here", "지금 보는 프로젝트")
      : here && row.value !== ARTIFACT_ALL_PROJECTS && row.value !== ARTIFACT_NO_PROJECT
        ? t("artifacts.hereElsewhere", "다른 프로젝트 — 사이드바는 {{name}}", { name: here.name ?? basename(here.path) })
        : "";
    if ((chip.dataset.tip ?? "") !== tip) chip.dataset.tip = tip;
  });
  writeHidden(strip, rows.length === 0);
  // 고른 칸이 띠의 끝 너머에 있으면 보이게 — 띠는 가로로 구른다.
  const chosen = held.get(picked);
  if (chosen && strip._shown !== picked) {
    strip._shown = picked;
    chosen.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }
}

/* 띠의 칸 하나를 고른다 — 이미 고른 칸이면 아무 일도 없다. */
function pickArtifactProject(view, value) {
  const flow = artifactFilter.tab === ARTIFACT_FLOW_TAB;
  const held = (flow ? artifactFlowProject() : artifactPickedProject())?.value ?? ARTIFACT_ALL_PROJECTS;
  if (value === held) return;
  artifactFilter.project = value;
  changeArtifactFilter(view);
}

/* 「새 N · 모두 읽음」 — 아직 열지 않은 발행이 있는 동안만 선다. */
function paintArtifactUnseenClear(view) {
  const button = view.querySelector(".artifacts-unseen-clear");
  const n = artifactUnseen.size;
  writeHidden(button, n === 0);
  if (n > 0) writeTextContent(button, t("artifacts.unseenClear", "새 {{n}} · 모두 읽음", { n }));
}

function artifactColumns(view) {
  const tuning = artifactTuning(view);
  const grid = view.querySelector(".artifacts-grid");
  const width = Math.max(0, grid.clientWidth - tuning.gap);
  return Math.max(1, Math.floor(width / (tuning.cardMin + tuning.gap)));
}

/* 얼굴 없는 카드의 종류: 「글이 얼굴인」 탭(`plain`)에 속한 종류다. 그 탭의 카드 높이와 카드의
 * 얼굴이 같은 말을 해야 한다 — 종류 하나가 한쪽만 바꾸면 빈 얼굴이나 빈 높이가 남는다. */
function artifactKindPlain(kind) {
  return ARTIFACT_TABS.some((row) => row.plain === true && row.kinds.includes(kind));
}

/* 카드 한 장의 옷 — 제자리에서. 노드는 풀의 것이고 id만 갈아입는다. */
function dressArtifactCard(node, row, selected) {
  if (node._artifactRow !== row) {
    node._artifactRow = row;
    node.dataset.id = row.id;
    node.dataset.kind = row.kind;
    const title = node.querySelector(".artifact-card-title");
    title.textContent = row.title;
    // 발행한 페이지의 설명은 제목의 풍선이다 — 카드의 셋째 줄은 만든 이의 것이다.
    title.dataset.tip = row.description ?? "";
    node.classList.toggle("is-missing", artifactMissing.has(row.id));
    // 얼굴 없는 카드(글이 얼굴인 탭의 종류)는 종류 칩 대신 낱말 한 줄로 선다 — 탭의 높이와 같은 말.
    const plain = artifactKindPlain(row.kind);
    node.classList.toggle("is-plain", plain);
    const subtype = node.querySelector(".artifact-card-subtype");
    subtype.textContent = plain ? artifactKindWord(row) : "";
    subtype.hidden = !plain;
    dressArtifactTaskChip(node.querySelector(".artifact-card-task"), row);
    dressArtifactMaker(node.querySelector(".artifact-card-maker"), row.origin ?? {}, { knownBranch: true });
    // 그림 있는 카드의 종류 배지(2026-11-06) — 발행한 판은 「v2」, 아니면 종류의 낱말. 글 카드는 하위 종류가 말한다.
    const kind = node.querySelector(".artifact-card-kind");
    kind.hidden = plain;
    kind.textContent = plain ? "" : row.version
      ? t("artifacts.publishedVersion", "v{{n}}", { n: row.version })
      : t(
      ARTIFACT_KIND_WORDS[row.kind]?.key ?? "artifacts.kind.other",
      ARTIFACT_KIND_WORDS[row.kind]?.word ?? "기타",
    );
    const lead = node.querySelector(".artifact-card-lead");
    const leadWords = plain ? artifactLeadWords(row) : "";
    lead.textContent = leadWords;
    lead.hidden = leadWords === "";
    const feedback = node.querySelector(".artifact-card-feedback");
    const said = Number(row.feedback_count) || 0;
    feedback.hidden = said === 0;
    feedback.textContent = said > 0 ? t("artifacts.feedbackCount", "피드백 {{n}}", { n: said }) : "";
    node.querySelector(".artifact-card-glyph use")
      .setAttribute("href", `#i-${ARTIFACT_KIND_GLYPH[row.kind] ?? "file"}`);
    // claude.ai 아티팩트는 제 파비콘(이모지)을 글리프 자리에 입는다.
    const emoji = node.querySelector(".artifact-card-emoji");
    emoji.textContent = row.favicon ?? "";
    emoji.hidden = !row.favicon;
    node.querySelector(".artifact-card-glyph").hidden = Boolean(row.favicon);
    // 문서(md)는 기존 미리보기 활자의 첫 블록이 얼굴이다(t-3233 §3).
    const doc = node.querySelector(".artifact-card-doc");
    const block = row.kind === "document" ? artifactExcerpt(row.preview?.text ?? "") : "";
    doc.textContent = block;
    doc.hidden = block === "";
    // 글이 얼굴인 카드(`plain`)에는 그림을 띄울 얼굴이 없다 — 그 카드가 스크린숏을 청하면 원본
    // 파일 전체(최대 4 MiB)가 서랍의 캐시로 와서, 보이지 않는 그림을 카드 120장 몫까지 들고
    // 있었다(t-54317). 그림은 서랍이 열 때 청한다.
    if (artifactCardPictured(row) && !artifactPreviews.get(row.id) && !artifactMissing.has(row.id)) {
      void askArtifactThumb(node, row.id);
    }
  }
  // 그림 자리는 행의 상태 하나가 정한다(`artifactCardThumb`) — 판에서 빠졌다가 다시 붙은 카드, 다른 id를 받은 노드, 같은
  // 행으로 다시 그리는 카드, 본 판이 옷을 입은 뒤에 준 그림(t-59665 ⑤)이 모두 이 길을 지난다(t-129552 고침 2 · 3).
  paintArtifactCardThumb(node, row);
  if (artifactAsksThumbnail(row) && !artifactMissing.has(row.id)) askArtifactThumbnail(row);
  // 반영 상태는 행과 따로 움직인다(git의 답이 뒤에 온다): 행이 바뀌었거나 그 답이 움직인
  // 때에만 다시 입는다.
  if (node._landingRow !== row || node._landingGeneration !== artifactLandingGeneration) {
    node._landingRow = row;
    node._landingGeneration = artifactLandingGeneration;
    const landing = node.querySelector(".artifact-card-landing");
    dressArtifactLanding(landing, artifactLandingSay(row));
    // 배지 줄은 비는 일이 없다(2026-11-06): 글 카드는 하위 종류가, 그림 있는 카드는 종류 · 판의 배지가 선다.
  }
  // 바뀐 것만 쓴다: 같은 글자와 같은 값을 다시 쓰는 것도 쓰기라, 고른 표시만 옮기는 그리기가
  // 보이는 카드마다 글자 노드를 갈고 속성을 다시 세우게 된다(t-40649).
  writeTextContent(node.querySelector(".artifact-card-when"), artifactWhenWords(row));
  // 「새」와 프로젝트의 낱말은 행과 따로 움직인다 — 열어 보면 「새」가 내려가고, 띠에서 「전체」를 고르면 낱말이 선다.
  const unseen = artifactUnseen.has(row.id);
  const fresh = node.querySelector(".artifact-card-new");
  if (unseen) writeTextContent(fresh, t("artifacts.unseenOne", "새"));
  writeHidden(fresh, !unseen);
  const citedBy = artifactCitations.get(row.id)?.length ?? 0;
  const cited = node.querySelector(".artifact-card-cited");
  if (citedBy > 0) {
    writeTextContent(cited.lastChild, String(citedBy));
    const tip = t("artifacts.citedTip", "세컨드 브레인의 지식 페이지 {{n}}개가 이 아티팩트를 말합니다", { n: citedBy });
    if (cited.dataset.tip !== tip) cited.dataset.tip = tip;
  }
  writeHidden(cited, citedBy === 0);
  const place = node.querySelector(".artifact-card-place");
  const placeWord = artifactFilter.project === ARTIFACT_ALL_PROJECTS ? artifactPlaceWord(row.origin ?? {}) : "";
  writeTextContent(place, placeWord);
  writeHidden(place, placeWord === "");
  node.classList.toggle("is-selected", selected);
  writeAttribute(node, "aria-selected", selected ? "true" : "false");
}

/* 카드가 말하는 프로젝트의 낱말 — 띠의 칸과 같은 이름이고, 곳을 말하지 않는 행은 아무것도 말하지 않는다. */
function artifactPlaceWord(origin) {
  const value = artifactPlaceValue(origin);
  if (value === ARTIFACT_NO_PROJECT) return "";
  return artifactProjects.find((choice) => choice.value === value)?.label ?? basename(value);
}

/* 만든 이의 한 줄 — 에이전트의 표식, 모델(자동화가 만든 것은 그 자동화의 이름), 판, 브랜치. 카드는 창이 아는
 * 워크트리의 브랜치만 단다(2026-11-06 — 모르는 워크트리의 폴더 이름 `team-<해시>`는 출처 구실을 못 했다); 페이지
 * 머리띠는 제 브랜치 낱말을 그대로 쓰고 모델 칸이 없다. 출처가 말하는 것만 서고, 아무것도 말하지 않으면 줄째
 * 숨는다: 「출처 없음」은 서랍의 말이다. */
function dressArtifactMaker(line, origin, { knownBranch = false } = {}) {
  const agent = origin.agent ?? "";
  const pane = artifactPaneWord(origin.pane);
  // A card names only a branch the window knows (a worktree it lists); the page strip keeps the word the origin gives.
  const branch = knownBranch ? artifactKnownBranch(origin) : artifactBranchWord(origin);
  const model = line.querySelector(".artifact-card-maker-model");
  const said = model ? artifactModelWords(agent, origin.model ?? "") || artifactAutomationWord(origin.automation) : "";
  const mark = line.querySelector(".artifact-card-maker-mark");
  if (line.dataset.agent !== agent) {
    line.dataset.agent = agent;
    mark.replaceChildren();
    if (agent) mark.appendChild(agentIcon(agentRows.find((held) => held.id === agent) ?? { id: agent, name: agentName(agent) }));
  }
  mark.hidden = agent === "";
  mark.dataset.tip = agent ? [agentName(agent), origin.model].filter(Boolean).join(" · ") : "";
  if (model) {
    writeTextContent(model, said);
    model.hidden = said === "";
  }
  const paneNode = line.querySelector(".artifact-card-maker-pane");
  paneNode.textContent = pane;
  paneNode.hidden = pane === "";
  const branchNode = line.querySelector(".artifact-card-maker-branch");
  branchNode.textContent = branch;
  branchNode.hidden = branch === "";
  line.querySelector(".artifact-card-maker-sep").hidden = pane === "" || branch === "";
  line.hidden = agent === "" && said === "" && pane === "" && branch === "";
}

/* 모델의 낱말 — 에이전트 이름으로 시작하면 되풀이하지 않는다(`claude` + `claude-opus-5-5` → 「opus-5-5」).
 * 카드와 서랍 머리가 이 한 함수를 쓴다. 온전한 값은 풍선과 세부 정보에 있다. */
function artifactModelWords(agent, model) {
  return agent !== "" && model.startsWith(`${agent}-`) ? model.slice(agent.length + 1) : model;
}

/* 자동화의 이름 — 아는 것은 카탈로그의 낱말, 모르는 것은 그 낱말 그대로. */
function artifactAutomationWord(automation) {
  if (!automation) return "";
  const held = ARTIFACT_AUTOMATION_WORDS[automation];
  return held ? t(held.key, held.word) : automation;
}

/* 창이 아는 워크트리의 브랜치 — 모르는 워크트리는 빈 낱말이다(폴더 이름을 브랜치인 듯 세우지 않는다). */
function artifactKnownBranch(origin) {
  return origin.worktree ? worktreeAt(origin.worktree)?.branch ?? "" : "";
}

/* 보고서 카드의 결론 — 목록이 이미 실어 온 앞 글(`preview_chars`)에서 제목 다음 첫 문단(2026-11-06). 마크다운
 * 미리보기에만: 대화록 · 로그의 원문은 결론이 아니다. 머리말 · 표의 줄은 건너뛴다. */
function artifactLeadWords(row) {
  if (row.preview?.kind !== "markdown") return "";
  const body = String(row.preview.text ?? "").replace(ARTIFACT_FENCE, "\n").replace(/^\s*#[^\n]*\n/, "");
  const first = body.split(/\n\s*\n/).map((one) => one.trim()).find((one) => one !== "" && !one.startsWith("#") && !one.startsWith("|"));
  return first ? artifactExcerpt(first) : "";
}

/* 카드가 그림을 청하는가 — 페이지 · claude.ai의 얼굴, 그리고 글 카드의 스크린샷 그림. */
function artifactAsksThumbnail(row) {
  return ARTIFACT_THUMB_KINDS.has(row.kind) || (ARTIFACT_SMALL_THUMB_KINDS.has(row.kind) && artifactKindPlain(row.kind));
}

/* 글이 얼굴이 아닌 자리의 스크린샷 카드인가 — 그 그림은 서랍의 미리보기(원본)다. 지금 탭 표에서 스크린샷은 글이 얼굴인
 * 증거 탭에만 서서, 작은 그림(`artifactAsksThumbnail`)을 청한다. */
function artifactCardPictured(row) {
  return row.kind === "screenshot" && !artifactKindPlain(row.kind);
}

/* 카드 얼굴에 보일 그림 — 행의 상태 하나에서 한 함수로 정한다(t-129552 고침 3). 노드가 든 그림은 읽지 않는다.
 * ① 지금 열쇠의 그림이 캐시에 있으면 그것. ② 없으면 그 카드가 마지막으로 든 그림(판 밖에서 온 것도)을 그 시한 안에서만 —
 *    지금 열쇠를 그리지 못했거나 파일이 없으면 아니다. 이때 카드는 새 그림을 기다리는 중이다(`held`).
 * ③ 아니면 글리프(빈 값). 열쇠가 바뀌면 캐시의 그림은 ②의 기록으로 옮겨 가므로, 시한이 지났거나 그리지 못한 그림이 다른
 *    길로 돌아올 자리가 없다. */
function artifactCardThumb(row) {
  if (!artifactAsksThumbnail(row)) {
    return { src: artifactCardPictured(row) ? artifactPreviews.get(row.id)?.data_url ?? "" : "", held: false };
  }
  const drawn = artifactThumbs.get(row.id);
  if (drawn !== undefined) return { src: drawn, held: false };
  const last = artifactThumbHeld.get(row.id);
  if (last !== undefined && last.until > performance.now() && !artifactThumbFailed.has(row.id) && !artifactMissing.has(row.id)) {
    return { src: last.src, held: true };
  }
  return { src: "", held: false };
}

/* 카드의 그림 자리를 `artifactCardThumb`대로 그린다 — 옷 입히기(다시 붙음 · 재사용 · 검색 · 스크롤 · 목록 다시 읽기)와 그림
 * 도착 · 시한 · 실패가 모두 이 한 길이다. 스크린샷이면 글 카드가 그림 자리를 연다(2026-11-06, `has-thumb`). 같은 값은 다시
 * 쓰지 않는다 — `_thumbSrc`는 이 노드에 마지막으로 쓴 값의 기록일 뿐, 무엇을 보일지 정하지 않는다. */
function paintArtifactCardThumb(node, row) {
  const { src, held } = artifactCardThumb(row);
  // 판에 선 그림은 쓰이는 중이다 — 캐시의 가장 새 자리로 옮겨, 다른 그림이 들어올 때 먼저 밀려나지 않게 한다. 노드가 그림을
  // 들지 않으므로, 보이는 카드의 그림이 밀려나면 다음 그리기(스크롤 한 번)에 글리프가 된다 — 전에는 노드의 그림이 메웠다.
  if (!held && src !== "" && artifactThumbs.get(row.id) === src) {
    artifactThumbs.delete(row.id);
    artifactThumbs.set(row.id, src);
  }
  if (node._thumbSrc !== src) {
    const thumb = node.querySelector(".artifact-card-thumb");
    thumb.hidden = src === "";
    thumb.src = src;
    node._thumbSrc = src;
  }
  markArtifactThumbHeld(node, held);
  node.classList.toggle("has-thumb", src !== "" && ARTIFACT_SMALL_THUMB_KINDS.has(row.kind) && artifactKindPlain(row.kind));
}

/* 판에 선 그 카드의 그림 자리를 다시 그린다 — 그림이 왔거나, 시한이 지났거나, 그리지 못했다. 판에서 빠진 카드는 다시 붙을 때
 * 옷 입히기가 같은 길로 그린다. */
function repaintArtifactCardThumb(id) {
  const node = artifactCardNodeFor(id);
  const row = artifactRows.get(id);
  if (node && row) paintArtifactCardThumb(node, row);
}

/* 열쇠가 바뀐 행이 마지막으로 든 그림(`src`, 지금 캐시에 있던 그림)을 그 시한과 함께 적는다. 새 그림이 오면 기록을 지우므로
 * (`rememberArtifactThumb`), 캐시에 그림이 있었다는 것은 그 뒤로 적힌 기록이 없다는 뜻이다 — 새 그림 없이 다시 쓰면 캐시가
 * 비어 있어 여기에 오지 않고, 시한은 늘지 않는다. 시한이 오면 기록을 지우고 판에 선 그 카드를 다시 그린다. */
function holdArtifactThumb(id, src, ms) {
  artifactThumbHeld.delete(id);
  if (!(ms > 0)) return;
  const held = { src, until: performance.now() + ms };
  artifactThumbHeld.set(id, held);
  setTimeout(() => {
    if (artifactThumbHeld.get(id) !== held) return;
    artifactThumbHeld.delete(id);
    repaintArtifactCardThumb(id);
  }, ms);
}

/* 카드가 앞 그림을 입고 새 그림을 기다리는가. 「갱신 중」은 로딩의 한 정의(`aria-busy`)로 말하고 그림 위에 맥박을 켜지
 * 않는다: 그 맥박(`usage-blank-pulse`)은 얼굴을 1.6 s마다 45 %까지 어둡게 했다 밝혀, 다시 쓰는 페이지마다 깜박임이 된다. */
function markArtifactThumbHeld(node, held) {
  if (Boolean(node._thumbHeld) === held) return;
  node._thumbHeld = held;
  if (held) node.setAttribute("aria-busy", "true");
  else node.removeAttribute("aria-busy");
}

/* 판의 이름 — 훅의 판 키(`term-4`)는 판이 머리에 다는 `term:4`로 읽는다. */
function artifactPaneWord(pane) {
  if (!pane) return "";
  const term = /^term-(\d+)$/.exec(pane);
  return term ? `term:${term[1]}` : pane;
}

/* 브랜치 — 워크트리가 없는 출처의 프로젝트 이름을 브랜치인 듯 보이지 않는다.
 * 창이 아는 워크트리면 그 브랜치, 모르면 워크트리 폴더의 이름. */
function artifactBranchWord(origin) {
  const path = origin.worktree;
  if (!path) return "";
  return worktreeAt(path)?.branch ?? basename(path);
}

/* 카드 아래 줄과 서랍 머리의 시각 — 이모지 없이(2026-11-06): 오늘 것은 상대 낱말(「3시간 전」, `spaceAgo`),
 * 그보다 오래된 것은 로케일의 날과 시각(「11월 5일 20:17」, `Intl.DateTimeFormat`). claude.ai에 올라간 것은
 * 종류 배지(「claude.ai」)가 말한다. */
function artifactWhenWords(row) {
  const ms = row.modified_ms;
  if (!ms) return spaceAgo(ms);
  const then = new Date(ms);
  return artifactIsToday(then) ? spaceAgo(ms) : artifactFormatters().dayClock.format(then);
}

function artifactIsToday(then, now = new Date()) {
  return then.getFullYear() === now.getFullYear()
    && then.getMonth() === now.getMonth()
    && then.getDate() === now.getDate();
}

/* 서랍 머리의 시각 — 오늘 것은 시·분, 그보다 오래된 것은 날과 시·분. 무엇의 시각인지는
 * 부르는 쪽이 앞에 붙인다(「보고서 12:58」): 시각만 서면 무엇의 시각인지 모른다. */
const ARTIFACT_CLOCK_TODAY = Object.freeze({ hour: "2-digit", minute: "2-digit", hour12: false });
const ARTIFACT_CLOCK_OLDER = Object.freeze({ month: "numeric", day: "numeric", ...ARTIFACT_CLOCK_TODAY });
/* 카드 아래 줄의 날 — 「9월 1일」. */
const ARTIFACT_DAY_WORDS = Object.freeze({ month: "long", day: "numeric" });

function artifactClockWords(ms) {
  if (!ms) return "";
  const then = new Date(ms);
  const formats = artifactFormatters();
  return (artifactIsToday(then) ? formats.clockToday : formats.clockOlder).format(then);
}

function artifactLocaleCode() {
  return locale === "system" ? systemLocale : locale;
}

/* 이 탭의 형식기 — 로케일마다 한 번 짓는다(t-40649). 형식기를 짓는 값은 그것으로 한 번 쓰는 값의
 * 몇십 배다: 카드마다 · 그리기마다 지으면 보이는 카드 수만큼 그 값을 내고, 느린 기계에서는 그것이
 * 누름과 그림 사이의 틈이 된다. */
let artifactFormatsCode = null;
let artifactFormats = null;

function artifactFormatters() {
  const code = artifactLocaleCode();
  if (artifactFormats === null || artifactFormatsCode !== code) {
    artifactFormatsCode = code;
    artifactFormats = {
      count: new Intl.NumberFormat(code),
      day: new Intl.DateTimeFormat(code, ARTIFACT_DAY_WORDS),
      dayClock: new Intl.DateTimeFormat(code, { ...ARTIFACT_DAY_WORDS, ...ARTIFACT_CLOCK_TODAY }),
      clockToday: new Intl.DateTimeFormat(code, ARTIFACT_CLOCK_TODAY),
      clockOlder: new Intl.DateTimeFormat(code, ARTIFACT_CLOCK_OLDER),
    };
  }
  return artifactFormats;
}

/* 마크다운 미리보기의 첫 활자 — 제목과 그 아래 첫 문단, 표식을 벗긴 글. 카드
 * 얼굴에 서는 활자라 몇 줄이면 되고, 나머지는 CSS가 자른다. */
/* 문서 카드의 얼굴(t-59665 ⑤): 미리보기 글의 첫 부분을 발췌한다 — 길이는 백엔드 표가 자른
 * 만큼(`preview_chars`, 1,200자)이고, 코드 울타리와 mermaid 블록(``` ~~~, 닫히지 않은 것은 끝까지)은
 * 발췌에서 뺀다: 그림 대신 글이 얼굴인 카드에 다이어그램의 원문이 서면 글이 아니다. 블록은
 * 「 — 」로 잇고, 보이는 줄 수는 CSS(`--artifact-doc-lines`)가 자른다. */
const ARTIFACT_FENCE = /(^|\n)[ \t]*(`{3,}|~{3,})[^\n]*(?:\n[\s\S]*?)?(?:\n[ \t]*\2[ \t]*(?=\n|$)|$)/g;
function artifactExcerpt(text) {
  const blocks = text.replace(ARTIFACT_FENCE, "\n").split(/\n\s*\n/).map((one) => one.trim()).filter((one) => one !== "");
  return blocks
    .map((block) => block
      .split("\n")
      .map((line) => line.replace(/^[#>*\-\s]+/, "").replace(/[*_\x60]/g, ""))
      .join(" ")
      .trim())
    .filter((block) => block !== "")
    .join(" — ");
}

function makeArtifactCardNode() {
  artifactCardCreations += 1;
  const node = document.createElement("div");
  node.className = "artifact-card";
  node.setAttribute("role", "option");
  node.tabIndex = -1;
  const face = document.createElement("div");
  face.className = "artifact-card-face";
  const glyph = document.createElement("span");
  glyph.className = "artifact-card-glyph";
  glyph.innerHTML = icon("file");
  const emoji = document.createElement("span");
  emoji.className = "artifact-card-emoji";
  emoji.hidden = true;
  const doc = document.createElement("span");
  doc.className = "artifact-card-doc";
  doc.hidden = true;
  const thumb = document.createElement("img");
  thumb.className = "artifact-card-thumb";
  thumb.alt = "";
  thumb.hidden = true;
  face.append(glyph, emoji, doc, thumb);
  // 칩 한 줄(t-36910): 보고서의 종류 · 작업 · 반영 상태. 작업 칩만 누르는 것이고, 목록 상자의
  // 한 칸 안이라 탭 순서 밖이다 — 같은 거르개의 키보드 길은 머리의 작업 고르개다.
  const chips = document.createElement("span");
  chips.className = "artifact-card-chips";
  const subtype = document.createElement("span");
  subtype.className = "artifact-card-subtype";
  const task = document.createElement("button");
  task.type = "button";
  task.className = "artifact-card-task";
  task.tabIndex = -1;
  const landing = document.createElement("span");
  landing.className = "artifact-card-landing";
  landing.hidden = true;
  // 그림 있는 카드의 종류 · 판 배지 — 아래 줄에서 배지 줄로 올라왔다(2026-11-06).
  const kind = document.createElement("span");
  kind.className = "artifact-card-kind";
  // 「새」(2026-11-10) — 발행되고 아직 아무도 열지 않은 페이지. 사이드바의 수가 가리키는 것이 어느 카드인지 말한다.
  const fresh = document.createElement("span");
  fresh.className = "artifact-card-new";
  fresh.hidden = true;
  // 「지식 N」(2026-11-10) — 세컨드 브레인의 페이지 N개가 이 아티팩트를 말한다: 그물 표식과 수.
  const cited = document.createElement("span");
  cited.className = "artifact-card-cited";
  cited.hidden = true;
  cited.innerHTML = icon("waypoints");
  const citedCount = document.createElement("span");
  cited.append(citedCount);
  chips.append(fresh, subtype, task, kind, cited, landing);
  const title = document.createElement("span");
  title.className = "artifact-card-title";
  const lead = document.createElement("span");
  lead.className = "artifact-card-lead";
  lead.hidden = true;
  const maker = document.createElement("span");
  maker.className = "artifact-card-maker";
  maker.hidden = true;
  const mark = document.createElement("span");
  mark.className = "artifact-card-maker-mark";
  const model = document.createElement("span");
  model.className = "artifact-card-maker-model";
  model.hidden = true;
  const pane = document.createElement("span");
  pane.className = "artifact-card-maker-pane";
  const sep = document.createElement("span");
  sep.className = "artifact-card-maker-sep";
  sep.setAttribute("aria-hidden", "true");
  sep.textContent = "·";
  const branch = document.createElement("span");
  branch.className = "artifact-card-maker-branch";
  maker.append(mark, model, pane, sep, branch);
  const foot = document.createElement("span");
  foot.className = "artifact-card-foot";
  const said = document.createElement("span");
  said.className = "artifact-card-said";
  const feedback = document.createElement("span");
  feedback.className = "artifact-card-feedback";
  feedback.hidden = true;
  said.append(feedback);
  // 「전체」에서는 카드가 제 프로젝트를 말한다(2026-11-10) — 한 프로젝트를 고른 동안은 띠가 이미 말한다.
  const place = document.createElement("span");
  place.className = "artifact-card-place";
  place.hidden = true;
  const when = document.createElement("span");
  when.className = "artifact-card-when";
  foot.append(said, place, when);
  node.append(face, chips, title, lead, maker, foot);
  return node;
}

/* 가상화된 키 DOM. 보이는 행(+overscan)의 카드만 서고, 풀의 노드는 id를 갈아입되
 * 만들어지지 않는다 — 필터 전환·검색·스크롤 모두 생성 0. 남는 노드는 풀에 남되
 * 판에서 떼어 둔다(hidden 노드는 여전히 셈에 든다). */
function artifactGridLayout(view) {
  const tuning = artifactTuning(view);
  const grid = view.querySelector(".artifacts-grid");
  const columns = artifactColumns(view);
  const width = Math.max(0, grid.clientWidth - tuning.gap * (columns + 1));
  const cardWidth = Math.floor(width / columns);
  // 얼굴 없는 카드(보고서 탭)는 폭이 변해도 높이가 같다 — 세 줄의 글이 전부다.
  const cardHeight = artifactTabRow(artifactFilter.tab).plain === true
    ? tuning.cardPlainHeight
    : tuning.cardHeight + (cardWidth - tuning.cardMin) * tuning.faceRatio;
  const rowHeight = cardHeight + tuning.gap;
  // 무리마다 머리 한 줄과 그 카드의 행들 — 세로 자리는 이 표 하나가 정한다.
  let top = 0;
  const places = artifactGroups.map((group) => {
    const head = top;
    const first = head + tuning.groupHead;
    const rows = Math.ceil(group.count / columns);
    top = first + rows * rowHeight;
    return { ...group, head, first, rows };
  });
  return { tuning, grid, columns, cardWidth, cardHeight, rowHeight, places, height: top + tuning.gap };
}

/* 풀이 한 번에 갖출 노드 수 — 가장 낮은 카드(얼굴 없는 보고서 카드)가 한 화면(+overscan)에
 * 세울 수 있는 자리. 탭을 바꿔 카드가 낮아지고 더 많이 보여도 그때 노드를 만들지 않는다 — 전환·
 * 검색의 생성은 0으로 남는다(t-36910). 무리마다 행이 끊기므로 무리 수만큼 행을 더 잡고, 카탈로그
 * 전체 행보다 많이 만들지는 않는다. */
function artifactPoolCapacity(layout) {
  const { tuning, grid, columns, places } = layout;
  const rowHeight = Math.min(tuning.cardPlainHeight, tuning.cardHeight) + tuning.gap;
  const rows = Math.ceil((grid.clientHeight + 2 * tuning.overscan * rowHeight) / rowHeight) + places.length;
  return Math.min(artifactRows.size, rows * columns);
}

/* 카드 한 장의 윗변 — 제 무리의 첫 행에서 몇 행 아래인가. */
function artifactCardTop(layout, index) {
  const place = layout.places.find((one) => index >= one.start && index < one.start + one.count);
  if (!place) return 0;
  return place.first + Math.floor((index - place.start) / layout.columns) * layout.rowHeight;
}

/* 위아래 화살표 — 같은 열의 위아래 행으로, 무리의 경계를 넘으면 이웃 무리의
 * 가장 가까운 행으로. 무리가 행을 끊으므로 「열 수만큼」은 틀린 걸음이다. */
function artifactVerticalStep(view, at, step) {
  const { columns, places } = artifactGridLayout(view);
  const g = places.findIndex((one) => at >= one.start && at < one.start + one.count);
  if (g < 0) return at;
  const place = places[g];
  const column = (at - place.start) % columns;
  const row = Math.floor((at - place.start) / columns) + step;
  if (row >= 0 && row < place.rows) return place.start + Math.min(row * columns + column, place.count - 1);
  const next = places[g + step];
  if (!next) return at;
  const nextRow = step > 0 ? 0 : next.rows - 1;
  return next.start + Math.min(nextRow * columns + column, next.count - 1);
}

/* 풀의 노드 하나를 제자리에 놓는다 — 자리가 달라진 때에만 쓴다: 같은 값을 다시 쓰는 것도
 * 쓰기라, 고른 표시만 옮기는 그리기가 보이는 카드마다 스타일 셋을 다시 세우게 된다(t-40649). */
function placeArtifactNode(node, x, y, width, height) {
  const place = `${x},${y},${width},${height}`;
  if (node._place === place) return;
  node._place = place;
  node.style.transform = `translate(${x}px, ${y}px)`;
  node.style.width = `${width}px`;
  node.style.height = `${height}px`;
}

function paintArtifactCards(view) {
  const layout = artifactGridLayout(view);
  const { tuning, grid, columns, cardWidth, cardHeight, rowHeight, places } = layout;
  const cards = view.querySelector(".artifacts-cards");
  const spacer = view.querySelector(".artifacts-spacer");
  const empty = view.querySelector(".artifacts-empty");
  let pool = artifactCardPools.get(view);
  if (!pool) {
    pool = { nodes: [], byId: new Map() };
    artifactCardPools.set(view, pool);
  }
  writeStyleValue(spacer, "height", `${layout.height}px`);
  // 작업 거르개가 비운 탭은 「아직 없습니다」가 아니라 무엇이 연결 안 됐는지를 말한다(바닥의 한 줄).
  const hideEmpty = artifactOrder.length > 0 || artifactError !== null || artifactEmptiedByTask();
  if (empty.hidden !== hideEmpty) empty.hidden = hideEmpty;
  for (const head of cards.querySelectorAll(".artifacts-group")) {
    const place = places.find((one) => one.period === head.dataset.period);
    if (head.hidden !== !place) head.hidden = !place;
    if (!place) continue;
    placeArtifactNode(head, tuning.gap, place.head, Math.max(0, grid.clientWidth - tuning.gap * 2), tuning.groupHead);
  }
  const lo = grid.scrollTop - tuning.overscan * rowHeight;
  const hi = grid.scrollTop + grid.clientHeight + tuning.overscan * rowHeight;
  const wanted = [];
  for (const place of places) {
    const rowStart = Math.max(0, Math.floor((lo - place.first) / rowHeight));
    const rowEnd = Math.min(place.rows, Math.ceil((hi - place.first) / rowHeight));
    const end = Math.min(place.start + place.count, place.start + rowEnd * columns);
    for (let index = place.start + rowStart * columns; index < end; index += 1) wanted.push(index);
  }
  const wantedSet = new Set(wanted.map((index) => artifactOrder[index]));
  // 풀은 가장 촘촘한 판의 자리 수만큼 한 번에 갖춘다 — 그 뒤의 탭 전환·검색은 노드를 만들지 않는다.
  for (let short = artifactPoolCapacity(layout) - pool.nodes.length; short > 0; short -= 1) {
    pool.nodes.push(makeArtifactCardNode());
  }
  // 제 id를 아직 보이는 노드는 그대로 두고, 나머지는 풀로 돌아간다. 한 노드가 그 id의 것인지는
  // 풀의 표(`byId`)가 말한다: 풀로 돌아간 노드에도 옛 id가 적혀 있어서, 적힌 id만 보면 그 id가 다시
  // 보이게 된 뒤에도 — 그 자리를 다른 노드가 받았는데 — 「아직 보이는 중」으로 읽혀 영영 풀로
  // 돌아오지 못한다. 그러면 열 수가 줄었다 늘 때마다(서랍을 여닫을 때마다) 풀이 새 노드를 짓고,
  // 그리기는 그 풀을 처음부터 끝까지 걷는다(t-40649: 500번 여닫으면 노드 5,500개).
  const free = new Set();
  const worn = new Map();
  for (const node of pool.nodes) {
    const id = node.dataset.id;
    const holds = pool.byId.get(id) === node;
    if (holds && wantedSet.has(id)) continue;
    if (holds) pool.byId.delete(id);
    free.add(node);
    if (id !== undefined) worn.set(id, node);
  }
  // 다시 보이게 된 id는 그 id를 입은 채 풀에 있던 노드가 먼저 받는다 — 옷이 그대로라 다시 입히지
  // 않는다. 그다음에 남은 자리를 남은 노드가 받는다.
  for (const id of wantedSet) {
    const node = pool.byId.has(id) ? null : worn.get(id);
    if (node && free.delete(node)) pool.byId.set(id, node);
  }
  for (const index of wanted) {
    const id = artifactOrder[index];
    let node = pool.byId.get(id);
    if (!node) {
      node = free.values().next().value;
      if (node) {
        free.delete(node);
      } else {
        node = makeArtifactCardNode();
        pool.nodes.push(node);
      }
      pool.byId.set(id, node);
    }
    const row = artifactRows.get(id);
    if (!row) continue;
    dressArtifactCard(node, row, id === artifactSelectedId);
    const place = places.find((one) => index >= one.start && index < one.start + one.count);
    const local = index - place.start;
    const x = tuning.gap + (local % columns) * (cardWidth + tuning.gap);
    const y = place.first + Math.floor(local / columns) * rowHeight;
    placeArtifactNode(node, x, y, cardWidth, cardHeight);
    if (node.parentElement !== cards) cards.appendChild(node);
  }
  // 이번 그림에서 자리를 받지 못한 노드는 판에서 뗀다.
  for (const node of free) {
    if (node.parentElement) node.remove();
  }
  paintArtifactEmpty(view);
}

/* 빈 화면의 말(2026-11-06) — 검색이 비운 것과 정말 빈 것을 가른다: 검색이 비웠으면 검색어와 「검색 지우기」,
 * 아니면 무엇이 모이는지와 「새로 만들기」. 그림은 제 <use>만 갈아입는다 — 카드 판은 노드를 새로 짓지 않는다. */
function paintArtifactEmpty(view) {
  const empty = view.querySelector(".artifacts-empty");
  if (empty.hidden) return;
  const query = artifactFilter.query.trim();
  writeAttribute(empty.querySelector(".artifacts-empty-mark use"), "href", `#i-${query ? "search" : "sparkles"}`);
  writeTextContent(empty.querySelector(".artifacts-empty-word"), query
    ? t(ARTIFACT_LABELS.emptySearch.key, ARTIFACT_LABELS.emptySearch.word, { query })
    : t("artifacts.empty", "아직 아티팩트가 없습니다"));
  // Enter has searched the text too (artifactBodyMatches is that answer): the hint
  // stops asking for it (v1.1.129 A2).
  const hint = artifactBodyMatches === null ? ARTIFACT_LABELS.emptySearchHint : ARTIFACT_LABELS.emptySearchHintBody;
  writeTextContent(empty.querySelector(".artifacts-empty-hint"), query
    ? t(hint.key, hint.word)
    : t("artifacts.emptyHint", "에이전트가 만든 페이지, claude.ai 아티팩트, 보고서와 스크린샷이 출처와 함께 모입니다."));
  const act = empty.querySelector(".artifacts-empty-act");
  writeTextContent(act, query
    ? t(ARTIFACT_LABELS.clearSearch.key, ARTIFACT_LABELS.clearSearch.word)
    : t(ARTIFACT_LABELS.fresh.key, ARTIFACT_LABELS.fresh.word));
  act.dataset.act = query ? "clear" : "new";
}

/* 썸네일 — 보이는 스크린샷 카드만 청한다. 답은 서랍과 같은 캐시에 들고, 카드가
 * 그 사이 다른 id를 입었으면 옷을 건드리지 않는다. */
async function askArtifactThumb(node, id) {
  const payload = await askArtifactPreview(id);
  if (!payload?.data_url || node.dataset.id !== id) return;
  const thumb = node.querySelector(".artifact-card-thumb");
  thumb.src = payload.data_url;
  thumb.hidden = false;
}

/* 미리보기 한 장이 캐시에서 차지하는 바이트 — 본체 캐시가 세는 것(`PreviewPayload::cost`)과 같은 셈: 글은 UTF-8
 * 바이트(한글 한 글자 셋), 그림의 data URL은 글자 수(ASCII), 증거 요약(`digest`)은 그것이 든 글의 바이트다. 한 장의
 * 셈은 한 번만 한다 — 캐시를 비울 때 든 것 전부를 다시 세므로(t-84799 g). */
const artifactPreviewSizes = new WeakMap();
const artifactPreviewEncoder = new TextEncoder();

function artifactPreviewSize(payload) {
  if (payload === null || typeof payload !== "object") return 0;
  let size = artifactPreviewSizes.get(payload);
  if (size === undefined) {
    const bytes = (text) => (typeof text === "string" ? artifactPreviewEncoder.encode(text).length : 0);
    size = (payload.data_url?.length ?? 0) + bytes(payload.text) +
      (payload.digest ? bytes(JSON.stringify(payload.digest)) : 0);
    artifactPreviewSizes.set(payload, size);
  }
  return size;
}

async function askArtifactPreview(id) {
  const held = artifactPreviews.get(id);
  if (held) {
    // Looked at again: to the back of the line, so the cache lets go of the one nobody has looked at lately (t-84799 h).
    artifactPreviews.delete(id);
    artifactPreviews.set(id, held);
    return held;
  }
  const pending = artifactPreviewAsks.get(id);
  if (pending) return pending;
  const ask = (async () => {
    try {
      const payload = await invoke("artifact_preview", { id });
      // 「없음」은 기억하지 않는다 — 페이지의 썸네일은 뒤에 그려진다.
      if (payload?.kind === "none") return payload;
      const cap = artifactTuning(artifactsView() ?? document.documentElement).thumbCache;
      // 개수만 세던 캐시는 스크린숏 120장(한 장 원본 최대 4 MiB의 data URL)을 들 수 있었다
      // (t-80604) — 본체 캐시의 바이트 상한을 목록이 실어 보내고, 그보다 큰 한 장은 보여 주되
      // 기억하지 않는다.
      const budget = artifactListing.thumb?.cache_bytes ?? Infinity;
      const size = artifactPreviewSize(payload);
      if (size > budget) return payload;
      let cached = 0;
      for (const kept of artifactPreviews.values()) cached += artifactPreviewSize(kept);
      while (artifactPreviews.size > 0 && (artifactPreviews.size >= cap || cached + size > budget)) {
        const [oldest, kept] = artifactPreviews.entries().next().value;
        artifactPreviews.delete(oldest);
        cached -= artifactPreviewSize(kept);
      }
      artifactPreviews.set(id, payload);
      return payload;
    } catch (error) {
      return { kind: "none", error: String(error) };
    } finally {
      artifactPreviewAsks.delete(id);
    }
  })();
  artifactPreviewAsks.set(id, ask);
  return ask;
}

/* ---- 렌더 썸네일 큐 (t-3233 §3) ---------------------------------------- */

/* 보이는 카드 하나의 썸네일을 청한다. 이미 있거나 실패했으면 아무것도 하지
 * 않고, 큐가 표의 상한에 찼으면 이번엔 건너뛴다 — 카드가 다음 그림에서도
 * 보이면 다시 청한다. */
function askArtifactThumbnail(row) {
  const id = row.id;
  if (artifactThumbs.has(id) || artifactThumbFailed.has(id)) return;
  if (artifactThumbActiveId === id || artifactThumbQueue.includes(id)) return;
  if (artifactSeenShotHolds(row)) return;
  const cap = artifactListing.thumb?.queue_max ?? 1;
  if (artifactThumbQueue.length >= cap) return;
  artifactThumbQueue.push(id);
  // 한 박자 뒤에: 옷을 입히는 그림이 아직 도는 중이고, 첫 카드의 노드는 옷을
  // 다 입은 뒤에야 판에 붙는다 — 지금 펌프를 돌리면 그 카드를 「안 보인다」고
  // 건너뛴다.
  queueMicrotask(() => void pumpArtifactThumbs());
}

/* 본 판이 이 행의 지금 열쇠로 그림을 찍었거나 찍는 중이다 — 그림이 아직 캐시에 없으면 그 답이 오는 중이므로
 * 숨은 판에 한 번 더 그리게 하지 않는다. 그 답이 그림이면 카드에 입히고, 아니면 대기열을 다시 채워 이 카드가
 * 제 차례를 얻는다. 청하는 쪽과 대기열을 비우는 쪽이 같이 읽는다. */
function artifactSeenShotHolds(row) {
  return row != null && artifactSeenShots.get(row.id) === artifactThumbnailKey(row);
}

/* 큐의 펌프 — 동시 1. 청할 차례가 온 카드가 그 사이 스크롤로 사라졌으면
 * 청하지 않는다(보이는 카드만). 답이 그림이면 캐시에 들고 아직 그 id를 입은
 * 노드에 입히고, 아니면 실패로 적어 다시 청하지 않는다(글리프로 물러남). */
async function pumpArtifactThumbs() {
  if (artifactThumbBusy) return;
  artifactThumbBusy = true;
  try {
    for (;;) {
      if (artifactThumbQueue.length === 0) refillArtifactThumbQueue();
      if (artifactThumbQueue.length === 0) break;
      const id = artifactThumbQueue.shift();
      if (artifactThumbs.has(id) || artifactThumbFailed.has(id) || artifactSeenShotHolds(artifactRows.get(id))) continue;
      if (artifactCardNodeFor(id) === null) continue;
      artifactThumbActiveId = id;
      const key = artifactThumbnailKey(artifactRows.get(id));
      let answer = null;
      try {
        answer = await invoke("artifact_thumbnail", { id });
      } catch {
        answer = null;
      }
      artifactThumbActiveId = null;
      if (key !== artifactThumbnailKey(artifactRows.get(id))) {
        refillArtifactThumbQueue();
        continue;
      }
      if (typeof answer?.data_url === "string" && answer.data_url !== "") {
        rememberArtifactThumb(id, answer.data_url);
        const row = artifactRows.get(id);
        repaintArtifactCardThumb(id);
        // 서랍이 이 페이지를 들고 있으면 그 미리보기도 이 그림이다 — 스크린샷의 서랍은 원본을 읽는다.
        const view = artifactsView();
        if (view && artifactSelectedId === id && row && ARTIFACT_THUMB_KINDS.has(row.kind)) void paintArtifactPreview(view, row);
      } else {
        artifactThumbFailed.add(id);
        // 그리지 못한 열쇠의 얼굴은 글리프다(t-129552): 앞 그림의 기록도 여기서 끝난다 — 다음 다시 쓰기가 실패를 지워도
        // 앞 그림은 돌아오지 않는다. 판에 선 카드는 지금, 판에서 빠진 카드는 다시 붙을 때 글리프로 선다.
        artifactThumbHeld.delete(id);
        repaintArtifactCardThumb(id);
      }
      refillArtifactThumbQueue();
    }
  } finally {
    artifactThumbBusy = false;
    artifactThumbActiveId = null;
  }
}

/* A full queue defers visible cards; every settled picture gives them a seat. */
function refillArtifactThumbQueue() {
  const view = artifactsView();
  if (!view) return;
  for (const node of view.querySelectorAll(".artifact-card")) {
    const row = artifactRows.get(node.dataset.id);
    if (row && artifactAsksThumbnail(row)) askArtifactThumbnail(row);
  }
}

/* 지금 판에 서서 그 id를 입고 있는 카드 노드, 없으면 null. */
function artifactCardNodeFor(id) {
  const view = artifactsView();
  const node = view?.querySelector(`.artifact-card[data-id="${CSS.escape(id)}"]`) ?? null;
  return node?.isConnected ? node : null;
}

function rememberArtifactThumb(id, dataUrl) {
  const cap = artifactTuning(artifactsView() ?? document.documentElement).thumbCache;
  // 같은 id를 다시 적으면 캐시는 자라지 않는다 — 먼저 빼서 비우기가 그 id(와 방금 적힌 본 판의 열쇠)를 밀어내지
  // 않게 하고, 다시 넣어 가장 새 것으로 세운다.
  artifactThumbs.delete(id);
  while (artifactThumbs.size >= cap) {
    const oldest = artifactThumbs.keys().next().value;
    if (oldest === undefined) break;
    artifactThumbs.delete(oldest);
    // 본 판의 열쇠는 그림이 캐시에 있는 동안만 「찍었다」는 뜻이다 — 밀려난 그림은 다시 청할 수 있다.
    artifactSeenShots.delete(oldest);
  }
  artifactThumbs.set(id, dataUrl);
  // 새 그림이 왔다 — 앞 그림의 기록은 끝나고, 다음 다시 쓰기가 이 그림으로 새 시한을 연다.
  artifactThumbHeld.delete(id);
}

/* 고른 카드가 보이게 격자를 옮긴다 — 서랍이 선 뒤의 격자로 잰다: 서랍이 서면 격자가 좁아져 열이
 * 줄고 뒤의 무리가 아래로 내려가므로, 그 전의 자리로 옮기면 방금 드러낸 카드가 다음 다시 그리기에
 * 풀로 돌아간다. 가상 카드는 제 행이 보일 때까지 없으므로 DOM이 아니라 렌더러의 자리로 먼저 옮기고,
 * 선 노드를 마저 맞춘다. */
function revealArtifactCard(view, id) {
  const index = artifactOrder.indexOf(id);
  if (index >= 0) {
    const layout = artifactGridLayout(view);
    const { grid, columns, cardHeight, places } = layout;
    const top = artifactCardTop(layout, index);
    if (top < grid.scrollTop || top + cardHeight > grid.scrollTop + grid.clientHeight) {
      // 무리의 첫 행이면 그 무리의 머리까지 함께 든다.
      const place = places.find((one) => index >= one.start && index < one.start + one.count);
      grid.scrollTop = place && index - place.start < columns ? place.head : top;
    }
  }
  paintArtifactCards(view);
  view.querySelector(`.artifact-card[data-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: "nearest" });
}

/* 드러내 달라고 한 카드 — 격자의 폭이 바뀌어 다시 그릴 때 한 번 더 드러낸다(서랍이 서는 폭 변화는
 * 관찰자가 다음 프레임에 본다). */
let artifactRevealPending = null;

function selectArtifact(view, id, { reveal = false } = {}) {
  const was = artifactSelectedId;
  // 읽는 칸이 이미 서 있었는가 — 그대로 서 있으면 격자의 폭도 그대로다(t-134792).
  const detail = view.querySelector(".artifacts-detail");
  const reading = !detail.hidden;
  artifactSelectedId = id;
  // 서랍이 먼저 선다: 격자의 폭은 서랍이 정하고, 드러내기는 그 폭으로 잰다.
  paintArtifactDrawer(view);
  if (!reveal && reading && !detail.hidden && !artifactTabReadsTask()) {
    // 서랍을 연 채 다른 카드로 옮겼다: 고른 표시가 바뀐 두 카드만 고친다. 보이는 카드를 모두 다시 입히던 그리기는 격자의
    // 폭과 스크롤을 읽느라 방금 쓴 서랍의 레이아웃을 이 누름 안에서 강제했다(창의 엔진 WKWebView에서 잼, t-134792).
    markArtifactSelection(view, was, id);
  } else if (reveal) {
    artifactRevealPending = id;
    revealArtifactCard(view, id);
    // 관찰자는 다음 프레임의 레이아웃 뒤에 본다; 그 프레임이 지나도록 폭이 안 바뀌었으면 드러낼 일은
    // 끝난 것이다 — 나중의 창 크기 변화가 이 카드로 뛰어가지 않게 둘째 프레임에 지운다.
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (artifactRevealPending === id) artifactRevealPending = null;
    }));
  } else {
    paintArtifactCards(view);
  }
}

/* 고른 표시를 옮긴다 — 앞에 고른 카드와 새로 고른 카드 가운데 판에 서 있는 것만. 옷 입히기(`dressArtifactCard`)의 마지막
 * 두 줄과 같은 쓰기다. */
function markArtifactSelection(view, was, id) {
  if (was === id) return;
  const pool = artifactCardPools.get(view);
  for (const [one, on] of [[was, false], [id, true]]) {
    const node = one ? pool?.byId.get(one) : null;
    if (!node?.isConnected || node.dataset.id !== one) continue;
    node.classList.toggle("is-selected", on);
    writeAttribute(node, "aria-selected", on ? "true" : "false");
  }
}

function artifactBytesWord(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/* 서랍 — 판 자체가 아니라 글자와 목록의 줄을 고친다(`replaceChildren`은 본문·목차·증거의
 * 목록에만, 그것도 다른 아티팩트로 옮길 때만). */
function paintArtifactDrawer(view) {
  const drawer = view.querySelector(".artifacts-drawer");
  const empty = drawer.querySelector(".artifacts-drawer-empty");
  const detail = drawer.querySelector(".artifacts-detail");
  const row = artifactSelectedId ? artifactRows.get(artifactSelectedId) : null;
  writeHidden(empty, Boolean(row));
  if (detail.hidden !== !row) {
    detail.hidden = !row;
    sayDrawersDocked();
  }
  // 손잡이는 무엇을 읽는 동안만, 넓게 읽기는 사람이 켰고 읽는 것이 있을 때만 선다(2026-11-06).
  writeHidden(view.querySelector(".artifacts-grip"), !row);
  paintArtifactReading(view);
  if (!row) {
    detail.dataset.artifactId = "";
    paintArtifactBundle(view);
    return;
  }
  const landed = artifactReaderLandingSay(row);
  paintArtifactBar(drawer, row, landed);
  paintArtifactCited(drawer, row);
  paintArtifactFlowReader(drawer, row);
  writeTextContent(drawer.querySelector(".artifact-detail-title"), row.title);
  // 바뀐 것만 쓴다(t-134792): 같은 값을 다시 쓰는 것도 쓰기라, 아무것도 바뀌지 않은 다시 읽기가 서랍을 통째로 다시 칠했다.
  const put = (key, value) => {
    const cell = drawer.querySelector(`.artifact-meta [data-meta="${key}"]`);
    writeTextContent(cell, value ?? "");
    writeHidden(cell.previousElementSibling, !value);
    writeHidden(cell, !value);
  };
  put("kind", artifactKindWord(row));
  put("bytes", artifactBytesWord(row.bytes ?? 0));
  put("created", row.created_ms ? new Date(row.created_ms).toLocaleString() : "");
  put("modified", row.modified_ms ? `${new Date(row.modified_ms).toLocaleString()} (${spaceAgo(row.modified_ms)})` : "");
  put("path", row.url ?? row.path);
  // 반영의 낱말은 칩에, 커밋과 시각은 여기와 칩의 풍선에.
  put("landing", landed?.tip ?? "");
  for (const { field } of ARTIFACT_ORIGIN_FIELDS) put(field, row.origin?.[field] ?? "");
  // 작업의 줄은 번호와 그 이름을 함께 말한다.
  if (row.origin?.task && row.origin?.work_summary) put("task", `${row.origin.task} · ${row.origin.work_summary}`);
  writeHidden(drawer.querySelector(".artifact-no-origin"), ARTIFACT_ORIGIN_FIELDS.some(({ field }) => row.origin?.[field]));
  // claude.ai 아티팩트에는 파일이 없다: Finder와 경로 복사는 설 자리가 없다.
  // 사라진 파일도 Finder에 보일 것이 없다.
  const fileless = !row.path;
  // 창 안에서 열리는 종류는 머리의 「열기」가 맡는다(t-55370).
  const inWindow = artifactOpensInWindow(row);
  writeHidden(drawer.querySelector(".artifact-detail-open"), !inWindow);
  writeHidden(drawer.querySelector('.artifact-actions [data-artifact-action="open"]'), inWindow);
  writeDisabled(drawer.querySelector('[data-artifact-action="reveal"]'), fileless || artifactMissing.has(row.id));
  writeDisabled(drawer.querySelector('[data-artifact-action="copy"]'), fileless);
  put(
    "retention",
    artifactListing.retentionDays > 0
      ? t("artifacts.retentionDays", "{{n}}일", { n: artifactListing.retentionDays })
      : t("artifacts.retentionLedger", "원장과 같음"),
  );
  // 점프는 갈 곳이 있을 때만 선다.
  const seat = artifactSeatFor(row);
  writeDisabled(drawer.querySelector('[data-artifact-jump="card"]'), seat === null);
  writeDisabled(drawer.querySelector('[data-artifact-jump="task"]'), !row.origin?.task);
  writeDisabled(drawer.querySelector('[data-artifact-jump="worktree"]'), !row.origin?.worktree);
  if (detail.dataset.artifactId !== row.id) {
    detail.dataset.artifactId = row.id;
    // 다른 아티팩트로 옮겼다: 그 미리보기가 올 때까지 읽는 자리를 비운다 — 한 보고서의 본문이
    // 다른 보고서의 머리 아래 서지 않고, 그 사이의 배치가 버릴 본문을 재지 않는다(t-40649).
    // 제목 줄은 이 행의 것이니 선다; 본문이 제 제목으로 시작하면 그때 물러난다.
    drawer.querySelector(".artifact-preview").hidden = true;
    drawer.querySelector(".artifact-preview-writing").hidden = true;
    drawer.querySelector(".artifact-outline").hidden = true;
    drawer.querySelector(".artifact-detail-title").hidden = false;
    // 다른 아티팩트는 제 처음부터 읽는다 — 이 누름이 아니라 다음 화면 프레임에서, 서랍이 움직였을 때만 맨 위로 돌린다.
    // 여기서 scrollTop을 쓰면 방금 감춘 본문과 새 머리의 레이아웃을 이 누름 안에서 강제했다(t-134792).
    rewindArtifactDrawer(drawer);
    void paintArtifactPreview(view, row);
  }
  paintArtifactBundle(view);
}

/* 서랍을 맨 위로 — 다음 화면 프레임의 처음에 한 번, 서랍이 움직였으면(`_scrolled`). 깃발은 그때 읽는다: 그 프레임의
 * 스크롤 사건이 이 프레임 콜백보다 먼저 오므로, 누르기 직전의 스크롤도 여기서 보인다. 그 프레임이 어차피 할 배치를
 * 앞당길 뿐 한 번 더 시키지 않는다. */
function rewindArtifactDrawer(drawer) {
  if (drawer._rewind) return;
  drawer._rewind = requestAnimationFrame(() => {
    drawer._rewind = 0;
    if (!drawer._scrolled) return;
    drawer._scrolled = false;
    drawer.scrollTop = 0;
  });
}

/* 이 아티팩트를 말하는 지식 페이지들 — 없으면 줄째 숨는다. 목록은 그 페이지들이 바뀐 때에만 다시 짓는다. */
function paintArtifactCited(drawer, row) {
  const box = drawer.querySelector(".artifact-cited");
  const pages = artifactCitations.get(row.id) ?? [];
  writeHidden(box, pages.length === 0);
  if (pages.length === 0) return;
  const painted = [row.id, artifactLocaleCode(), ...pages.map((page) => page.page)].join("\n");
  if (box._painted === painted) return;
  box._painted = painted;
  writeTextContent(box.querySelector(".artifact-cited-head"),
    t("artifacts.citedHead", "이 아티팩트를 말하는 지식 페이지 {{n}}", { n: pages.length }));
  box.querySelector(".artifact-cited-list").replaceChildren(...pages.map((page) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "artifact-cited-page";
    button.dataset.citedPath = page.path;
    button.dataset.tip = page.page;
    button.innerHTML = icon("waypoints");
    const word = document.createElement("span");
    word.textContent = page.title;
    button.append(word);
    return button;
  }));
}

/* 서랍 머리의 한 줄: 작업 · 반영 · 무엇의 언제 · 만든 이 · 이 작업의 보고서. 시각 앞에는
 * 그것이 무엇의 시각인지가 선다(「보고서 12:58」) — 반영된 시각은 칩의 풍선과 세부 정보에 있다. */
function paintArtifactBar(drawer, row, landed) {
  const bar = drawer.querySelector(".artifact-detail-bar");
  dressArtifactTaskChip(bar.querySelector(".artifact-detail-task"), row);
  dressArtifactLanding(bar.querySelector(".artifact-detail-landing"), landed);
  // 무엇의 시각인지는 곁의 종류 배지가 말하고(2026-11-06), 풍선은 둘을 한 줄로 다시 말한다 — 시각만 서면
  // 무엇의 시각인지 모른다.
  const what = artifactKindWord(row);
  const time = artifactWhenWords(row);
  writeTextContent(bar.querySelector(".artifact-detail-kind"), what);
  const when = bar.querySelector(".artifact-detail-when");
  writeTextContent(when, time);
  writeAttribute(when, "data-tip", t("artifacts.detail.when", "{{what}} {{time}}", { what, time }));
  // 만든 이: 에이전트의 표식과 모델의 낱말(자동화가 만든 것은 그 이름). 온전한 값은 풍선과 세부 정보에 있다.
  const maker = bar.querySelector(".artifact-detail-maker");
  const agent = row.origin?.agent ?? "";
  const model = row.origin?.model ?? "";
  const said = artifactModelWords(agent, model) || artifactAutomationWord(row.origin?.automation);
  if (maker.dataset.agent !== agent || maker.dataset.said !== said) {
    maker.dataset.agent = agent;
    maker.dataset.said = said;
    maker.replaceChildren();
    if (agent) maker.appendChild(agentIcon(agentRows.find((held) => held.id === agent) ?? { id: agent, name: agentName(agent) }));
    if (said !== "") maker.append(document.createTextNode(said));
  }
  writeHidden(maker, agent === "" && said === "");
  writeAttribute(maker, "data-tip", [agent ? agentName(agent) : "", model].filter(Boolean).join(" · "));
  paintArtifactAttempts(bar.querySelector(".artifact-detail-attempts"), row);
}

async function paintArtifactPreview(view, row) {
  const drawer = view.querySelector(".artifacts-drawer");
  const md = drawer.querySelector(".artifact-preview-md");
  const img = drawer.querySelector(".artifact-preview-image");
  const text = drawer.querySelector(".artifact-preview-text");
  const none = drawer.querySelector(".artifact-preview-none");
  const truncated = drawer.querySelector(".artifact-preview-truncated");
  // 페이지의 미리보기는 제 카드가 이미 그린 썸네일이다 — 들고 있으면 묻지 않고,
  // 없으면 런타임이 그 썸네일을(아직 없으면 「없음」을) 답한다. 사라진 파일은
  // 묻지 않고 그렇다고 말한다.
  const rendered = ARTIFACT_THUMB_KINDS.has(row.kind) ? artifactThumbs.get(row.id) : null;
  const payload = artifactMissing.has(row.id)
    ? { kind: "none", error: t("artifacts.missing.file", "파일이 사라졌습니다 — 카탈로그의 행만 남았습니다.") }
    : rendered
      ? { kind: "image", data_url: rendered }
      : await askArtifactPreview(row.id);
  // 기다리는 사이 다른 카드로 옮겼으면 그 카드의 그림이 이긴다.
  if (drawer.querySelector(".artifacts-detail").dataset.artifactId !== row.id) return;
  drawer.querySelector(".artifact-preview").hidden = false;
  // 증거는 원문이 아니라 런타임이 읽어 준 요약으로 선다 — 요약이 있으면 원문은 접힌다.
  const digested = paintArtifactDigest(drawer, payload);
  md.hidden = payload.kind !== "markdown";
  img.hidden = payload.kind !== "image" || !payload.data_url;
  text.hidden = payload.kind !== "text" || digested;
  none.hidden = !(payload.kind === "none" || (payload.kind === "image" && !payload.data_url));
  truncated.hidden = payload.truncated !== true;
  const badge = payload.kind === "markdown" ? writingBadgeWords(payload.writing) : null;
  const writing = drawer.querySelector(".artifact-preview-writing");
  const writingHits = writing.querySelector(".artifact-preview-writing-hits");
  writing.hidden = badge === null;
  writing.querySelector(".artifact-preview-writing-line").textContent = badge?.text ?? "";
  writingHits.textContent = badge?.hits ?? "";
  writingHits.hidden = !badge?.hits;
  if (payload.kind === "markdown") {
    if (md._painted !== payload.text) {
      md._painted = payload.text;
      layArtifactBody(view, md, payload.text ?? "");
    }
  } else if (payload.kind === "image" && payload.data_url) {
    img.src = payload.data_url;
  } else if (payload.kind === "text" && !digested) {
    layArtifactText(view, text, payload.text ?? "");
  }
  if (!none.hidden) {
    none.textContent = payload.error
      ? payload.error
      : payload.kind === "image"
        ? t("artifacts.previewTooBig", "표 상한보다 큰 이미지입니다 — 「열기」로 보세요.")
        : t("artifacts.previewNone", "이 종류는 미리보기가 없습니다.");
  }
  // 그림이 아직 없는 페이지 · claude.ai는 막다른 한 줄 대신 그림 자리와 「열기」(2026-11-06). 사라진 파일은
  // 그 말 그대로 선다. 창 안에서 열리는 것의 그림은 눌러서 연다.
  const awaiting = !none.hidden && !payload.error && ARTIFACT_THUMB_KINDS.has(row.kind);
  writeHidden(drawer.querySelector(".artifact-preview-placeholder"), !awaiting);
  if (awaiting) none.hidden = true;
  img.classList.toggle("is-openable", artifactOpensInWindow(row));
  const body = payload.kind === "markdown" ? md : null;
  paintArtifactTitle(drawer, row, body);
  // 목차는 본문의 높이를 이 누름 안에서 읽지 않는다 — 읽으면 새 본문 전체의 레이아웃을 강제했다(200 KB 보고서에 62~84 ms,
  // t-134792). 한 번에 선 본문은 글이 짧지 않으면 목차 줄을 지금 세우고, 길이는 그 프레임의 레이아웃 뒤에 확인한다(`outlineArtifactBody`).
  // 나눠 서는 본문은 마지막 조각 뒤에 잰다. 본문이 아닌 미리보기는 목차를 지금 걷는다.
  if (body === null) paintArtifactOutline(view, null);
  else if (!md._landing) outlineArtifactBody(view, md);
}

/* 읽는 칸의 마크다운 본문(t-134792) — 판 밖의 그릇에 한 번에 짓고(DOM을 짓는 일은 싸다), 처음 블록 몇 개만 판에 세운 뒤
 * 나머지는 화면 프레임마다 정해진 수씩 옮긴다(수는 토큰). 큰 보고서를 한 번에 세우면 창의 엔진이 그 레이아웃에 62~84 ms를
 * 쓰는 동안 화면이 멈췄다. 다 옮긴 뒤의 본문은 한 번에 그린 것과 노드까지 같다. 그 사이 같은 그릇에 새 본문이 서면 남은
 * 옮기기는 멈추고(그릇은 버려진다), 다른 종류의 미리보기로 옮겨 숨은 본문은 끝까지 채워 둔다 — 다시 고르면 그대로 선다.
 * 그릇에서는 글만 짓고, ```mermaid 그림은 블록이 판에 선 뒤 그 자리에서 고른다: 창의 그림 관찰자는 문서 밖의 블록을 첫
 * 프레임에 놓아 버려서, 그릇에서 고르면 첫 블록들 뒤의 그림이 영영 코드로 남았다. */
function layArtifactBody(view, md, text) {
  const holder = document.createElement("div");
  const marked = mdLineMarks;
  // The artifact reader takes no source-line review notes (`mdLineMarks`).
  mdLineMarks = false;
  try {
    paintMarkdown(holder, text);
  } finally {
    mdLineMarks = marked;
  }
  splitArtifactCodePaths(holder);
  const tuning = artifactTuning(view);
  const landing = {};
  md._landing = landing;
  md.replaceChildren(...takeArtifactBlocks(holder, tuning.readerFirstBlocks));
  paintMarkdownDiagrams(md);
  const step = () => {
    if (md._landing !== landing) return;
    if (holder.firstChild !== null) {
      md.append(...takeArtifactBlocks(holder, tuning.readerBatchBlocks));
      paintMarkdownDiagrams(md);
      requestAnimationFrame(step);
      return;
    }
    md._landing = null;
    if (md._painted === text) outlineArtifactBodyLater(view, md);
  };
  if (holder.firstChild === null) md._landing = null;
  else requestAnimationFrame(step);
}

/* 그릇의 앞에서 노드 `count`개를 떼어 돌려준다. */
function takeArtifactBlocks(holder, count) {
  const taken = [];
  while (taken.length < count && holder.firstChild !== null) {
    const node = holder.firstChild;
    node.remove();
    taken.push(node);
  }
  return taken;
}

/* 요약 없는 원문(t-134792) — 한 조각(토큰의 글자 수, 줄 끝에서 자름)을 지금 세우고 나머지는 화면 프레임마다 한 조각씩 같은
 * 글 상자에 글 마디로 덧붙인다. 512 KB를 한 번에 넣으면 창의 엔진이 그 레이아웃에 66 ms를 썼고, 64 KB 한 조각은 7~8 ms였다.
 * 다 붙인 뒤의 글은 한 번에 넣은 것과 같다(복사도). 새 글이 서면 남은 조각은 멈춘다. */
function layArtifactText(view, pre, value) {
  const slice = Math.max(1, artifactTuning(view).readerTextSlice);
  const end = (from) => {
    const cut = Math.min(value.length, from + slice);
    if (cut >= value.length) return cut;
    const line = value.lastIndexOf("\n", cut - 1);
    return line >= from ? line + 1 : cut;
  };
  const landing = {};
  let at = end(0);
  pre._landing = at < value.length ? landing : null;
  pre.textContent = value.slice(0, at);
  if (pre._landing === null) return;
  const step = () => {
    if (pre._landing !== landing) return;
    const next = end(at);
    pre.appendChild(document.createTextNode(value.slice(at, next)));
    at = next;
    if (at < value.length) requestAnimationFrame(step);
    else pre._landing = null;
  };
  requestAnimationFrame(step);
}

/* 한 번에 선 본문의 목차(t-134792) — 머리말은 레이아웃 없이 안다. 그래서 긴 본문의 목차 줄은 본문과 함께 지금 세워 그 프레임의
 * 한 배치에 든다: 레이아웃 뒤에 줄을 세우면 같은 프레임에 배치가 한 번 더 들어, Chromium 하네스(120 Hz)에서 그 프레임이 제 간격을
 * 넘기고 다음 프레임 하나를 잃었다(서랍 열기 최대 24 → 32 ms). 높이는 레이아웃 전에는 모르므로 지금은 글의 길이로만 가른다 —
 * 토큰 `--artifact-outline-long-chars`의 길이에 못 미치는 글에는 줄을 세우지 않는다(세웠다가 그 프레임에 거두면 그 글에 배치가
 * 한 번 더 들고, 곧 지울 단추가 DOM에 섰다). 어느 쪽이든 그 프레임의 레이아웃 뒤에 목차의 길이 규칙
 * (`paintArtifactOutline`)이 확인하고, 다를 때만 고쳐 세운다. 새로 고른 것은 제 처음부터 읽는다 — 서랍이 움직였으면 누름이 다음
 * 프레임 처음에 맨 위로 돌린다. */
function outlineArtifactBody(view, md) {
  const heads = [...md.querySelectorAll(".md-head")];
  const headed = heads.length >= ARTIFACT_OUTLINE_MIN_HEADS;
  const long = headed && (md._painted?.length ?? 0) >= artifactTuning(view).outlineLongChars;
  standArtifactOutline(view, md, long ? heads : [], long);
  if (headed) outlineArtifactBodyLater(view, md, long);
}

/* 목차를 잰다 — 본문의 마지막 블록이 선 뒤, 그것을 배치한 화면 프레임의 레이아웃이 끝난 자리(크기 관찰자가 불리는 때)에서 한
 * 번. 그때는 레이아웃이 이미 끝나 있어 높이를 읽어도 새로 배치시키지 않고, 목차 줄은 본문과 같은 프레임에 선다. 누름이 이미
 * 정해 둔 본문(`stood`: 줄을 세웠으면 참, 세우지 않았으면 거짓)은 잰 답이 다를 때만 고친다(그 프레임이 칠하기 전에). 숨은 본문은
 * 보일 때까지 기다린다. 그 사이 그 본문이 다른 본문으로 바뀌었거나 아직 서는 중이면 재지 않는다. */
function outlineArtifactBodyLater(view, md, stood = null) {
  md._outlineFor = md._painted;
  md._outlineStood = stood;
  md._outlineWatch ??= new ResizeObserver(() => {
    const text = md._outlineFor;
    if (text === null || text === undefined) return;
    md._outlineFor = null;
    md._outlineWatch.unobserve(md);
    if (md._painted !== text || md._landing || md.hidden) return;
    paintArtifactOutline(view, md, md._outlineStood);
  });
  // 다시 관찰하면 다음 레이아웃 뒤에 한 번 불린다(관찰자는 처음 본 크기를 늘 알린다).
  md._outlineWatch.unobserve(md);
  md._outlineWatch.observe(md);
}

/* 읽는 칸의 코드에서 경로는 「/」 뒤에서만 줄을 바꾼다(2026-11-06): 마디마다 한 덩어리로 싸고 그 사이에
 * <wbr>을 둔다 — 복사하면 원래 글자 그대로다. 「/」가 없는 코드는 그대로 둔다. */
function splitArtifactCodePaths(body) {
  for (const code of body.querySelectorAll(".md-code")) {
    const text = code.textContent;
    if (!text.includes("/")) continue;
    code.replaceChildren(...text.split(/(?<=\/)/).flatMap((part, at) => {
      const seg = document.createElement("span");
      seg.className = "md-code-seg";
      seg.textContent = part;
      return at === 0 ? [seg] : [document.createElement("wbr"), seg];
    }));
  }
}

/* 제목은 한 번만 선다: 본문이 제 제목으로 시작하면(보고서의 첫 머리말이 곧 행의 제목이다)
 * 서랍의 제목 줄은 물러나고 본문의 머리말이 제목이다 — 행의 제목은 80자에서 잘리지만
 * 본문의 머리말은 다 보인다. */
function paintArtifactTitle(drawer, row, body) {
  const lead = body?.firstElementChild?.classList.contains("md-head") ? body.firstElementChild : null;
  const said = lead ? lead.textContent.replace(/\s+/g, " ").trim() : "";
  drawer.querySelector(".artifact-detail-title").hidden = row.title !== "" && said.startsWith(row.title);
}

/* ---- 목차 — 긴 보고서의 머리말 전부 (t-36910) ---------------------------- */

function setArtifactOutlineOpen(strip, open) {
  strip.querySelector(".artifact-outline-toggle").setAttribute("aria-expanded", open ? "true" : "false");
  strip.querySelector(".artifact-outline-list").hidden = !open;
}

/* 본문을 그린 뒤 한 번: 머리말을 모으고, 두 화면보다 긴 보고서에만 목차를 세운다. 짧은
 * 보고서에는 서지 않는다 — 한눈에 보이는 글에 목차는 줄 하나의 낭비다. 목차의 길이 규칙은 여기 하나이고, 본문의 높이를 읽는다.
 * 누름이 이미 그 답대로 정해 둔 줄(`stood`)은 다시 쓰지 않는다 — 같은 줄을 다시 세우면 그 프레임에 배치가 한 번 더 든다. */
function paintArtifactOutline(view, body, stood = null) {
  const drawer = view.querySelector(".artifacts-drawer");
  const heads = body ? [...body.querySelectorAll(".md-head")] : [];
  const long = heads.length >= ARTIFACT_OUTLINE_MIN_HEADS
    && body.scrollHeight > drawer.clientHeight * artifactTuning(view).outlineScreens;
  if (long === stood) return;
  // 읽는 자리는 본문을 잰 김에 함께 읽는다 — 아래의 쓰기 뒤에 읽으면 배치를 한 번 더 시킨다.
  const fromTheTop = long && drawer.scrollTop === 0;
  standArtifactOutline(view, body, long ? heads : [], fromTheTop);
}

/* 목차 줄을 세운다 — 레이아웃을 읽지 않는다(읽는 자리를 재야 할 때만 `noteArtifactOutlinePlace`가 읽는다). 머리말이
 * 없으면(`heads`가 비면) 줄을 걷는다. */
function standArtifactOutline(view, body, heads, fromTheTop) {
  const strip = view.querySelector(".artifacts-drawer .artifact-outline");
  const list = strip.querySelector(".artifact-outline-list");
  const long = heads.length > 0;
  strip.hidden = !long;
  strip._heads = long ? heads : null;
  // 첫 머리말이 본문의 맨 앞이면 그것은 제목이다 — 처음부터 읽는 동안 목차 줄은 그 제목을 되풀이하지 않는다.
  strip._titled = long && heads[0] === body.firstElementChild;
  strip._tops = null;
  strip._at = -1;
  setArtifactOutlineOpen(strip, false);
  if (!long) {
    list.replaceChildren();
    return;
  }
  list.replaceChildren(...heads.map((head, at) => {
    const item = document.createElement("li");
    const jump = document.createElement("button");
    jump.type = "button";
    jump.dataset.at = String(at);
    jump.dataset.level = head.tagName.slice(1);
    jump.textContent = head.textContent;
    item.appendChild(jump);
    return item;
  }));
  strip.querySelector(".artifact-outline-toggle").textContent = t("artifacts.outline.toggle", "목차 · {{n}}", { n: heads.length });
  // 처음부터 읽는 보고서의 읽는 자리는 첫 머리말이다 — 재지 않고 안다. 머리말마다의 자리는 읽는
  // 사람이 처음 스크롤할 때 한 번 잰다: 여는 순간에 재면 방금 세운 본문을 한 번 더 배치시킨다(t-40649).
  if (fromTheTop) {
    strip._at = 0;
    markArtifactOutlineNow(strip);
  } else {
    noteArtifactOutlinePlace(view);
  }
  // 넓게 읽기의 목차는 글 곁의 열이고 늘 펼쳐져 있다.
  if (view.classList.contains("is-reading-wide")) setArtifactOutlineOpen(strip, true);
}

/* 지금 읽는 머리말을 목차 줄과 목차 열에 적는다(2026-11-06) — 제목 위에 있는 동안 목차 줄은 「목차 · N」만
 * 말하고(제목이 바로 아래 서 있다), 열은 첫 절을 밝힌다. */
function markArtifactOutlineNow(strip) {
  const at = strip._at;
  const onTitle = at === 0 && strip._titled === true;
  writeTextContent(strip.querySelector(".artifact-outline-now"), onTitle ? "" : strip._heads[at]?.textContent ?? "");
  const lit = onTitle ? 1 : at;
  for (const [index, button] of [...strip.querySelectorAll(".artifact-outline-list button")].entries()) {
    if (button.classList.contains("is-now") !== (index === lit)) button.classList.toggle("is-now", index === lit);
  }
}

/* 머리말마다의 자리(서랍의 스크롤 좌표) — 한 번 재어 두고, 서랍의 폭이 바뀌거나 접힌 구역이
 * 열리고 닫힐 때 버린다. 스크롤은 이 값만 읽으므로 배치를 다시 시키지 않는다. */
function artifactOutlineTops(drawer, strip) {
  if (!strip._tops) {
    const base = drawer.getBoundingClientRect().top - drawer.scrollTop;
    strip._tops = strip._heads.map((head) => head.getBoundingClientRect().top - base);
  }
  return strip._tops;
}

/* 지금 읽는 자리의 머리말을 목차 줄에 적는다 — 읽는 줄 위에 선 마지막 머리말(이분 탐색),
 * 바뀐 때만 쓴다. */
function noteArtifactOutlinePlace(view) {
  const drawer = view.querySelector(".artifacts-drawer");
  const strip = drawer.querySelector(".artifact-outline");
  if (strip.hidden || !strip._heads) return;
  const tops = artifactOutlineTops(drawer, strip);
  const line = drawer.scrollTop + artifactTuning(view).outlineOffset;
  let at = 0;
  let low = 0;
  let high = tops.length - 1;
  while (low <= high) {
    const mid = (low + high) >> 1;
    if (tops[mid] <= line) {
      at = mid;
      low = mid + 1;
    } else {
      high = mid - 1;
    }
  }
  if (strip._at === at) return;
  strip._at = at;
  markArtifactOutlineNow(strip);
}

/* ---- 증거의 요약 — 원문 대신 수와 단계 (t-36910) -------------------------- */

function artifactLine(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
}

/* 통과·실패를 글리프와 낱말로 — 색만으로 말하지 않는다. */
function artifactStatusWords(ok) {
  return artifactVerdictWords(ok ? "pass" : "fail");
}

/* 결말 하나를 글리프와 낱말로. 모르는 낱말(옛 답)은 「확인 안 됨」이다. */
function artifactVerdictWords(verdict) {
  const held = ARTIFACT_VERDICT_WORDS[verdict] ?? ARTIFACT_VERDICT_WORDS.unknown;
  return `${held.glyph} ${t(held.key, held.word)}`;
}

/* 시험 한 번을 한 줄로: 「✓ 통과 · 통과 12 · 실패 0 · 무시됨 1 · 끝 코드 0」. 센 것이 없는
 * 실행(끝 코드만 아는 것)은 결말과 끝 코드만 말한다. */
function artifactTestsWords(tests) {
  const said = [artifactVerdictWords(tests.verdict)];
  if ((tests.suites ?? 0) > 0 || (tests.failed ?? 0) > 0) {
    said.push(t("artifacts.tests.passed", "통과 {{n}}", { n: artifactCountWord(tests.passed ?? 0) }));
    said.push(t("artifacts.tests.failed", "실패 {{n}}", { n: artifactCountWord(tests.failed ?? 0) }));
  }
  if ((tests.ignored ?? 0) > 0) said.push(t("artifacts.tests.ignored", "무시됨 {{n}}", { n: artifactCountWord(tests.ignored) }));
  if (Number.isInteger(tests.rc)) said.push(t("artifacts.tests.rc", "끝 코드 {{n}}", { n: tests.rc }));
  return said.join(" · ");
}

function artifactStepNode(step) {
  const item = artifactLine("li", "artifact-step", "");
  item.dataset.ok = step.ok ? "true" : "false";
  item.append(
    artifactLine("span", "artifact-step-n", `#${artifactCountWord(step.n ?? 0)}`),
    artifactLine("span", "artifact-step-status", artifactStatusWords(step.ok === true)),
    artifactLine("span", "artifact-step-verb", String(step.verb ?? "")),
    artifactLine("span", "artifact-step-target", String(step.target ?? "")),
    artifactLine("span", "artifact-step-ms", Number.isFinite(step.ms) ? `${artifactCountWord(step.ms)} ms` : ""),
  );
  if (step.ok !== true && step.error) item.appendChild(artifactLine("span", "artifact-step-error", String(step.error)));
  return item;
}

function artifactFoldNode(fold) {
  const steps = artifactCountWord(fold.steps ?? 0);
  const failed = Number(fold.failed) || 0;
  return artifactLine("li", "artifact-step-fold", failed > 0
    ? t("artifacts.digest.foldFailed", "… {{n}}단계 접힘 · 그중 실패 {{failed}}", { n: steps, failed: artifactCountWord(failed) })
    : t("artifacts.digest.fold", "… {{n}}단계 접힘", { n: steps }));
}

/* 단계 기록: 한 줄의 수(몇 단계 · 몇 실패 · 걸린 시간), 많이 쓴 동작, 그리고 단계의 목록. */
function paintArtifactSteps(box, digest) {
  const span = Number.isFinite(digest.started_ms) && Number.isFinite(digest.ended_ms)
    ? ` · ${elapsedWords(digest.ended_ms - digest.started_ms)}`
    : "";
  box.querySelector(".artifact-digest-summary").textContent = t(
    "artifacts.digest.steps",
    "단계 {{total}} · 실패 {{failed}}",
    { total: artifactCountWord(digest.total ?? 0), failed: artifactCountWord(digest.failed ?? 0) },
  ) + span;
  const notes = (Array.isArray(digest.verbs) ? digest.verbs : []).map((held) => `${held.verb} ${artifactCountWord(held.steps)}`);
  if (digest.other_verbs > 0) notes.push(t("artifacts.digest.others", "그 밖 {{n}}", { n: artifactCountWord(digest.other_verbs) }));
  if (digest.skipped > 0) notes.push(t("artifacts.digest.skipped", "읽지 못한 줄 {{n}}", { n: artifactCountWord(digest.skipped) }));
  if (digest.cut === true) notes.push(t("artifacts.digest.cut", "파일이 길어 앞부분만 읽었습니다."));
  // 세션 하나는 여러 작업에 걸친다: 작업이 적힌 단계가 몇인지 전체 옆에 말한다.
  if (Number.isFinite(digest.tasked)) notes.push(t("artifacts.digest.tasked", "작업이 적힌 단계 {{n}} / 전체 {{total}}", { n: artifactCountWord(digest.tasked), total: artifactCountWord(digest.total ?? 0) }));
  box.querySelector(".artifact-digest-notes").textContent = notes.join(" · ");
  box.querySelector(".artifact-digest-rows").replaceChildren(...(Array.isArray(digest.rows) ? digest.rows : [])
    .map((row) => (row.row === "fold" ? artifactFoldNode(row) : artifactStepNode(row))));
  box.querySelector(".artifact-digest-facts").replaceChildren();
}

/* 운영자의 상태 기록: 몇 번 움직였고, 마지막 동작이 무엇이고 어떻게 됐고, 막혔는가. */
function paintArtifactState(box, digest) {
  const lines = [t("artifacts.state.actions", "동작 {{n}}회", { n: artifactCountWord(digest.actions ?? 0) })];
  if (digest.last_verb) {
    const went = typeof digest.last_ok === "boolean" ? ` ${artifactStatusWords(digest.last_ok)}` : "";
    const at = digest.last_at_ms ? ` · ${artifactClockWords(digest.last_at_ms)}` : "";
    lines.push(t("artifacts.state.last", "마지막 동작 {{verb}}", { verb: digest.last_verb }) + went + at);
  }
  if (digest.last_error) lines.push(String(digest.last_error));
  lines.push(t("artifacts.state.failures", "연속 실패 {{n}}", { n: artifactCountWord(digest.consecutive_failures ?? 0) }));
  lines.push(t("artifacts.state.unchanged", "변화 없는 확인 {{n}}번", { n: artifactCountWord(digest.unchanged_looks ?? 0) }));
  lines.push(digest.stuck === true
    ? t("artifacts.state.stuck", "같은 동작을 되풀이하며 막힘")
    : t("artifacts.state.moving", "막히지 않음"));
  const recent = Array.isArray(digest.recent) ? digest.recent : [];
  const recentWord = t("artifacts.state.recent", "최근 동작");
  if (recent.length > 0) lines.push(`${recentWord}: ${recent.join(" → ")}`);
  paintArtifactFactLines(box, lines[0], lines.slice(1));
}

/* 그 밖의 JSON: 맨 위 값들을 이름과 함께 — 목록과 묶음은 크기로. */
const ARTIFACT_FACT_WORDS = Object.freeze({
  text: (fact) => String(fact.value ?? ""),
  number: (fact) => String(fact.value ?? ""),
  flag: (fact) => (fact.value === true ? t("artifacts.facts.yes", "예") : t("artifacts.facts.no", "아니오")),
  list: (fact) => t("artifacts.facts.list", "항목 {{n}}개", { n: artifactCountWord(fact.value ?? 0) }),
  record: (fact) => t("artifacts.facts.record", "값 {{n}}개", { n: artifactCountWord(fact.value ?? 0) }),
  nothing: () => t("artifacts.facts.nothing", "없음"),
});

function paintArtifactFacts(box, digest) {
  const lines = (Array.isArray(digest.facts) ? digest.facts : []).map((fact) => {
    const words = ARTIFACT_FACT_WORDS[fact.value?.is] ?? ARTIFACT_FACT_WORDS.nothing;
    return `${fact.key}: ${words(fact.value ?? {})}`;
  });
  if (digest.more > 0) lines.push(t("artifacts.facts.more", "그 밖 {{n}}개", { n: artifactCountWord(digest.more) }));
  if (digest.cut === true) lines.push(t("artifacts.digest.cut", "파일이 길어 앞부분만 읽었습니다."));
  paintArtifactFactLines(box, t("artifacts.facts.records", "기록 {{n}}개", { n: artifactCountWord(digest.records ?? 0) }), lines);
}

function paintArtifactFactLines(box, summary, lines) {
  box.querySelector(".artifact-digest-summary").textContent = summary;
  box.querySelector(".artifact-digest-notes").textContent = "";
  box.querySelector(".artifact-digest-rows").replaceChildren();
  box.querySelector(".artifact-digest-facts").replaceChildren(...lines.map((line) => artifactLine("li", "artifact-digest-fact", line)));
}

/* 시험 로그: 결말과 수 한 줄, 그리고 실패한 시험의 이름. 수는 이름의 수와 「그 밖 N」의
 * 합이다 — 원인별로 접지 않는다. */
function paintArtifactTests(box, digest) {
  const names = (Array.isArray(digest.failed_names) ? digest.failed_names : []).map((name) => `${ARTIFACT_STATUS_WORDS.fail.glyph} ${name}`);
  if (digest.more > 0) names.push(t("artifacts.digest.others", "그 밖 {{n}}", { n: artifactCountWord(digest.more) }));
  if (digest.cut === true) names.push(t("artifacts.digest.cut", "파일이 길어 앞부분만 읽었습니다."));
  paintArtifactFactLines(box, artifactTestsWords(digest), names);
  box.dataset.verdict = digest.verdict ?? "";
}

const ARTIFACT_DIGEST_PAINTERS = Object.freeze({
  steps: paintArtifactSteps,
  state: paintArtifactState,
  facts: paintArtifactFacts,
  tests: paintArtifactTests,
});

/* 미리보기의 답에 요약이 실려 왔으면 그것으로 그린다. 그렸으면 참 — 원문은 「원문 보기」
 * 뒤에 접히고, 펼칠 때에야 놓인다. 요약이 없으면(JSON이 아닌 글) 거짓이고 글이 그대로 선다. */
function paintArtifactDigest(drawer, payload) {
  const box = drawer.querySelector(".artifact-digest");
  const raw = box.querySelector(".artifact-digest-raw");
  const paint = payload.kind === "text" ? ARTIFACT_DIGEST_PAINTERS[payload.digest?.kind] ?? null : null;
  box.hidden = paint === null;
  raw.open = false;
  raw._text = paint ? payload.text ?? "" : "";
  raw.querySelector(".artifact-digest-raw-text").textContent = "";
  box.dataset.verdict = "";
  if (!paint) {
    box.querySelector(".artifact-digest-rows").replaceChildren();
    box.querySelector(".artifact-digest-facts").replaceChildren();
    return false;
  }
  paint(box, payload.digest);
  return true;
}

/* ---- 출처 링크 — 아티팩트 → 카드/작업/워크트리 --------------------------- */

/* 이 아티팩트의 워커가 지금 앉아 있는 판. 원장 명부(`paneLedger`)의 역이고,
 * 없으면 `null` — 끝난 워커의 카드는 없을 수 있다. */
function artifactSeatFor(row) {
  const worker = row.origin?.worker;
  const task = row.origin?.task;
  for (const [term, facts] of paneLedger) {
    if ((worker && facts.worker === worker) || (!worker && task && facts.taskId === task)) return term;
  }
  return artifactMakerTerm(row);
}

/* 보드는 열리면서 제 기본 선택을 고르므로(`openBoard`), 고르는 손은 그 첫 그림
 * **뒤에** 온다 — 보드의 자기 선택 문(`selectAgentGraphEntity`)으로, 판이 그
 * 카드를 실제로 들고 있을 때만. */
async function jumpFromArtifact(jump, id) {
  const row = artifactRows.get(id);
  if (!row) return;
  if (jump === "worktree") {
    if (row.origin?.worktree) await activateWorktree(row.origin.worktree);
    return;
  }
  const term = jump === "task"
    ? [...paneLedger].find(([, facts]) => facts.taskId === row.origin?.task)?.[0] ?? artifactSeatFor(row)
    : artifactSeatFor(row);
  if (term === null || term === undefined) {
    showError(t("artifacts.noSeat", "이 아티팩트의 워커는 지금 열린 판이 없습니다."));
    return;
  }
  // 지식 그래프의 좌석 문과 같은 길(`revealTaskBoardPane`).
  await revealTaskBoardPane(term);
}

/* ---- 액션 넷 ---------------------------------------------------------- */

/* 열고 있는 행들(t-16006). 한 번의 몸짓은 한 번만 연다: 열리는 사이 같은 행에 오는 또 다른
 * 「열기」는 같은 몸짓이다 — 더블클릭 끝에 이어 오는 Enter나 서랍의 「열기」를 연달아 누름.
 * 열렸든 실패했든 끝나면 풀리므로, 사람이 다시 누르는 것은 막지 않는다. */
const artifactOpening = new Set();

async function artifactAction(view, action, id) {
  // The press's hand, carried past the delete question (shell-boot.js
  // `flowHand`, t-75209): a delete is the person's (t-74975).
  const started = handNow();
  const row = artifactRows.get(id);
  if (!row) return;
  try {
    if (action === "open") {
      if (artifactOpening.has(id)) return;
      artifactOpening.add(id);
      try {
        // 페이지·문서·claude.ai 아티팩트는 창 안에서 연다(t-3233 §5); 나머지는
        // 기존대로 시스템 기본 앱이다. 갤러리가 연 페이지는 미리보기 탭이다(t-55370).
        if (!(await openArtifactPage(row, { glance: true }))) await invoke("artifact_open", { id });
      } finally {
        artifactOpening.delete(id);
      }
    } else if (action === "reveal") {
      await invoke("artifact_reveal", { id });
    } else if (action === "copy") {
      const path = await invoke("artifact_copy_path", { id });
      await clipboardText.write(String(path ?? row.path));
    } else if (action === "delete") {
      const answer = await askConfirm({
        title: t("artifacts.deleteTitle", "아티팩트를 삭제할까요?"),
        body: t("artifacts.deleteBody", "«{{name}}» — 카탈로그에서 지우고, 이 앱이 복사한 파일이면 파일도 지웁니다.", {
          name: row.title,
        }),
        confirm: t("artifacts.deleteConfirm", "삭제"),
        deny: t("artifacts.deleteDeny", "취소"),
        danger: true,
        cancel: false,
      });
      if (answer !== true) return;
      const gone = await invoke("artifact_delete", { id, confirmed: true }, { hand: flowHand(started) });
      if (gone) {
        artifactRows.delete(id);
        indexArtifactTasks();
        artifactPreviews.delete(id);
        artifactListing.total = Math.max(0, artifactListing.total - 1);
        if (artifactSelectedId === id) artifactSelectedId = null;
        applyArtifactFilter();
        paintArtifactCards(view);
        paintArtifactHead(view);
        paintArtifactDrawer(view);
        void refreshArtifactCounts();
      }
    }
  } catch (error) {
    showError(String(error));
  }
}

/* ---- 아티팩트 페이지 (t-3233 §5) ---------------------------------------
 *
 * claude.ai 아티팩트는 창 안 브라우저 판에 그 url — 전사·터미널의 링크 클릭이
 * 이미 타는 길(`openBrowserTab`)이고 둘째 길은 없다. 이 기계의 페이지(html/svg)
 * 도 같은 문으로 `file://`을 열되 창의 머리띠 한 줄을 얹고, 문서(md)는 기존
 * 마크다운 뷰어에 같은 머리띠를 얹는다. 열었으면 true, 이 길이 아닌 종류면
 * false — 그러면 부르는 쪽이 시스템 기본 앱으로 간다.
 *
 * 아티팩트를 여는 길(갤러리·서랍·상태 표시줄 알림·터미널 링크·「나란히」)은 모두 이 함수를
 * 지난다(t-55370). 그 아티팩트의 그 판을 이미 보이는 탭이 있으면 그 탭을 앞으로 세우고 끝이다 —
 * 판을 새로 만들지 않는다. 갤러리가 연 페이지(`glance`)는 미리보기 탭이고, 미리보기 탭이 서
 * 있으면 그 판이 새 주소로 옮겨 간다(Codex의 미리보기 탭, Claude의 패널 하나). */
async function openArtifactPage(row, { version = null, seat = null, hint = null, glance = false } = {}) {
  if (!artifactOpensInWindow(row)) return false;
  // A page the person opened is a place ⌘J can go back to.
  if (row.kind === "page" && row.path) rememberRecentPlace({ kind: "artifact", id: row.id, label: row.title ?? basename(row.path), path: row.path });
  // 여는 시계의 시작(t-59665 ⑧): 누른 때. 판이 서기까지의 기다림도 사람의 것이다.
  const pressedAt = performance.now();
  const standing = artifactTabFor(row, version);
  if (standing) return standArtifactTab(standing, { glance });
  if (row.kind === "web") {
    await openBrowserTab(row.url);
    return true;
  }
  if (row.kind === "page") {
    const facts = artifactStripFacts(row);
    if (version != null) facts.version = version;
    let path = row.path;
    if (facts.current != null) {
      const origin = activeTabId;
      const checkout = activeWorktreePath;
      const versions = await invoke("artifact_versions", { id: row.id });
      if (activeTabId !== origin || activeWorktreePath !== checkout) return true;
      facts.versions = Array.isArray(versions) ? versions : [];
      facts.versionsGeneration = artifactVersionsGeneration;
      path = artifactShownPath(facts);
      if (!path) throw new Error(t("artifacts.versionUnavailable", "선택한 발행 버전을 찾을 수 없습니다. 갤러리를 다시 읽어 주세요."));
    }
    // 갤러리의 미리보기는 서 있는 미리보기 탭을 옮긴다. 자리를 정한 길(만든 판 옆·「나란히」)은
    // 제 탭을 연다.
    const walking = glance && seat === null ? artifactGlanceTab() : null;
    if (walking) {
      walkArtifactGlance(walking, facts, path, pressedAt);
      return true;
    }
    // 만든 판 옆에 여는 길(`seat`)은 초점을 그 판에 둔다: 사람은 그 판에서
    // 쓰던 중이고, 페이지는 옆에 서기만 한다.
    const label = await openBrowserTab(pathAsFileUrl(path), seat === null ? {} : { makerSeat: seat, focus: false });
    const tab = tabs.find((one) => one.kind === "browser" && one.label === label);
    if (tab) {
      facts.hint = hint;
      tab.artifact = facts;
      if (glance && seat === null) tab.preview = true;
      // 탭 이름은 아티팩트의 제목이다 — 페이지가 제 이름을 말하기 전에도.
      renderTabs();
      if (stillShowing(tab)) paintBrowserView(tab);
      // 여는 길이 무엇이든 탭이 섰으면 본 것이다 — 「새 N」은 여기서 내려간다
      // (t-11958). 버전을 묻는 사이 사람이 자리를 옮겨 열지 않았으면 남는다.
      markArtifactSeen(row.id);
      startArtifactOpenClock(tab, pathAsFileUrl(path), pressedAt);
    }
    return true;
  }
  // 남은 것은 Markdown 문서다 — 창 안에서 열리는 종류는 `artifactOpensInWindow`가 가렸다.
  if (row.kind === "document") {
    // 갤러리는 모든 프로젝트의 문서를 늘어놓는데 프로젝트의 파일 문(`read_text_file`)은 제 뿌리
    // 밖의 경로를 막는다 — 막아야 하는 문이다(t-16006). 그래서 어느 문으로 열지는 저장소에 묻는다:
    // 창은 행의 id만 보내고, 열린 프로젝트의 문이 읽을 파일이면 `in_project`가 참이다. 실패는
    // 던진다 — 알림은 부른 쪽이 한 번만 띄운다.
    const held = await invoke("artifact_document", { id: row.id });
    if (!held.in_project) {
      openArtifactReadOnly(row, held);
      return true;
    }
    await openFile(row.path, { preview: true });
    const tab = tabs.find((one) => one.id === `file:${row.path}`);
    if (tab) {
      tab.artifact = artifactStripFacts(row);
      if (stillShowing(tab)) paintFileView(tab);
    }
    return true;
  }
  return false;
}

/* 창 안에서 열리는 아티팩트인가(t-3233 §5): 주소가 있는 claude.ai 아티팩트, 이 기계의 페이지,
 * Markdown 문서. 나머지는 시스템 기본 앱이다. 서랍 머리의 「열기」도 이것들에만 선다(t-55370). */
function artifactOpensInWindow(row) {
  if (row?.kind === "web") return Boolean(row.url);
  if (row?.kind === "page") return true;
  return row?.kind === "document" && extensionOf(row.path) === "md";
}

/* 탭이 지금 제 아티팩트의 파일 — 현재 파일이나 번호 붙은 판 — 을 보이는가. 링크를 따라 다른 곳에 간
 * 탭은 머리띠가 서 있어도 그 아티팩트를 보이지 않는다(`artifactFeedbackSeat`). */
function artifactTabOnItsFile(tab) {
  return artifactFeedbackSeat(tab) !== null;
}

/* 이 체크아웃에서 이 아티팩트를 이미 보이는 브라우저 탭(t-55370). 페이지는 그 판으로 — 판을 정하지
 * 않은 열기는 행이 말하는 판(발행물의 최신 번호, 아니면 현재 파일)이다 — 그리고 제 파일 위에 선 탭만.
 * claude.ai 아티팩트는 그 주소의 탭이다. 없으면 null. */
function artifactTabFor(row, version = null) {
  const here = (one) => one.kind === "browser" && one.worktree === activeWorktreePath;
  if (row.kind === "web") {
    const url = navigableUrlOf(row.url) ?? row.url;
    return tabs.find((one) => here(one) && !one.artifact && one.url === url) ?? null;
  }
  if (row.kind !== "page") return null;
  const wanted = version ?? row.version ?? null;
  return tabs.find((one) => here(one) && one.artifact?.id === row.id
    && (one.artifact.version ?? one.artifact.current ?? null) === wanted && artifactTabOnItsFile(one)) ?? null;
}

/* 아티팩트가 이미 가진 탭을 앞으로 세운다 — 새 판도 판 목록 읽기도 없다(t-55370). 갤러리가 아닌 길의
 * 열기는 일부러 연 것이라 미리보기 탭을 남는 탭으로 바꾼다: 파일 탭을 다시 여는 것과 같다(`openTab`). */
function standArtifactTab(tab, { glance = false } = {}) {
  if (!glance) keepTab(tab);
  setActiveTab(tab.id);
  if (tab.artifact) markArtifactSeen(tab.artifact.id);
  return true;
}

/* 갤러리의 미리보기 탭 — 이 체크아웃에서 아직 미리보기인 아티팩트 페이지 탭(t-55370). */
function artifactGlanceTab() {
  return tabs.find((one) => one.kind === "browser" && one.preview === true && one.artifact
    && one.worktree === activeWorktreePath) ?? null;
}

/* 미리보기 탭이 다른 아티팩트로 옮겨 간다: 판은 그대로 새 주소로 가고 — 엔진이 렌더러를 다시 쓴다 —
 * 탭은 새 아티팩트의 머리띠를 입는다. 떠나는 주소에서 늦게 오는 답은 사람의 탐색이 아니다
 * (`keepGlanceLeaving`). */
function walkArtifactGlance(tab, facts, path, pressedAt = performance.now()) {
  tab.glanceLeft = tab.url;
  tab.artifact = facts;
  submitBrowserAddress(tab, pathAsFileUrl(path));
  setActiveTab(tab.id);
  markArtifactSeen(facts.id);
  startArtifactOpenClock(tab, pathAsFileUrl(path), pressedAt);
}

/* 미리보기 탭을 제 아티팩트 밖으로 데려간 탐색 — 링크 따라가기, 뒤로 가기 — 은 사람의 것이다: 그 탭은
 * 남는 탭이 된다(t-55370). 미리보기가 방금 떠난 주소의 늦은 답은 그런 탐색이 아니다. */
function keepGlanceLeaving(tab) {
  if (!tab?.preview || !tab.artifact) return;
  if (artifactTabOnItsFile(tab)) {
    tab.glanceLeft = null;
    return;
  }
  if (tab.glanceLeft && sameFileUrl(tab.url, tab.glanceLeft)) return;
  keepTab(tab);
}

/* 열린 프로젝트 밖의 문서를 아무도 쓸 수 없는 탭으로 연다(t-16006): 저장소가 그 행에서 읽어 준
 * 글이 탭의 본문이다. 이 탭은 재시작 기록과 다시 열기 줄에 서지 않는다 — 두 길 모두 경로로
 * 프로젝트의 문을 다시 두드리기 때문이다. */
function openArtifactReadOnly(row, held) {
  const facts = artifactStripFacts(row);
  // 머리띠의 프로젝트 자리는 만든 곳이 아니라 이 파일이 사는 곳을 말한다.
  facts.project = artifactHomeOf(row.path);
  openTab({
    id: `artifact-doc:${row.id}`,
    kind: "file",
    path: row.path,
    text: held.text,
    draft: held.text,
    mode: renderedAs(row.path),
    readOnly: true,
    // 표의 상한에서 잘렸으면 파일의 크기 — 머리의 글이 앞부분만 보인다고 말한다.
    cut: held.truncated === true ? held.bytes : null,
    artifact: facts,
    preview: true,
  });
  markFirstRun("opened_file");
}

/* 이 파일이 사는 곳: 창이 그 폴더를 프로젝트로 알면 그 이름, 아니면 폴더 자체. */
function artifactHomeOf(path) {
  const holder = worktreeContaining(path);
  const project = holder ? projectOfWorktree(holder.path) : null;
  return project?.name ?? dirname(path);
}

/* 터미널이 찍은 `file://` 주소가 스토어의 발행물 — 현재 파일이나 보관된 판 —
 * 이면 그 아티팩트로, 머리띠를 얹어 연다. 판정은 스토어의 것이다
 * (`artifact_page_at`): 창은 스토어가 어디 있는지 추측하지 않는다. 스토어의
 * 것이 아니거나 물을 수 없으면 false — 부르는 쪽이 경로로 연다. */
async function openArtifactPageAt(path) {
  let found = null;
  try {
    found = await invoke("artifact_page_at", { path });
  } catch {
    return false;
  }
  if (!found?.artifact) return false;
  try {
    return await openArtifactPage(found.artifact, { version: found.version ?? null });
  } catch (error) {
    showError(String(error));
    return true;
  }
}

/* 발행한 판이 지금 이 창에 서 있으면 그 판 — `origin.pane` 은 창의 판 열쇠
 * (`term-<n>`)다. 판 번호는 창을 띄울 때마다 새로 나오므로 같은 번호가 같은
 * 판인 것은 그 판이 발행보다 먼저 태어났을 때뿐이다(`paneBorn`). 보드가 카드로
 * 보여 줄 수 있는 판(에이전트가 앉은 판)만 답하고, 아니면 `null`. */
function artifactMakerTerm(row) {
  const key = /^term-(\d+)$/.exec(row?.origin?.pane ?? "");
  if (key === null) return null;
  const term = Number(key[1]);
  const born = paneBorn.get(term);
  if (born === undefined || born > (row.modified_ms ?? 0)) return null;
  return paneAgents.has(term) ? term : null;
}

// Catalog changes invalidate version lists, including an in-flight answer.
let artifactVersionsGeneration = 0;

/* 머리띠의 원본 사실과 선택한 스냅샷은 탭이 들고 다닌다. 발행물(t-3952)은
 * 제 번호(`current`)와 고칠 원본(`sourcePath`)을 따로 든다 — `path`는 스토어의
 * 사본이라 고칠 곳이 아니다. */
function artifactStripFacts(row) {
  return {
    id: row.id,
    title: row.title,
    agent: row.origin?.agent ?? "",
    project: basename(row.origin?.project ?? row.origin?.worktree ?? "") || "",
    path: row.path,
    current: row.version ?? null,
    sourcePath: row.source_path ?? null,
    versions: null,
    version: row.version ?? null,
    // 만든 판의 열쇠와 그 발행 시각 — 주석의 받을 곳이 `artifactMakerTerm`의
    // 같은 물음(그 판이 발행보다 먼저 태어났는가)으로 판을 찾는다(t-11958).
    maker: row.origin?.pane ?? null,
    madeAt: row.modified_ms ?? 0,
    hint: null,
    // 머리띠의 만든 이 한 줄과 「피드백 N · vN」(t-11959). 「나란히」는 이 행으로
    // 둘째 판을 연다.
    origin: row.origin ?? {},
    feedbackCount: Number(row.feedback_count) || 0,
    feedbackVersion: Number.isInteger(row.feedback_version) ? row.feedback_version : null,
    row,
  };
}

/* 지금 고른 판의 파일: 번호를 골랐으면 그 불변 스냅샷, 아니면 현재 파일. */
function artifactShownPath(facts) {
  const version = facts?.version ?? facts?.current ?? null;
  if (version == null) return facts?.path ?? "";
  return facts?.versions?.find((one) => one.n === version)?.path ?? "";
}

/* 두 file:// 주소가 같은 파일인가 — 브라우저가 돌려준 주소는 인코딩이 다를 수
 * 있어 풀어서 견준다. 조각·질의는 파일이 아니다. */
function sameFileUrl(a, b) {
  const plain = (url) => {
    const bare = String(url ?? "").split(/[?#]/)[0];
    try {
      return decodeURI(bare);
    } catch {
      return bare;
    }
  };
  return plain(a) !== "" && plain(a) === plain(b);
}

/* 브라우저 주석이 아티팩트의 어느 판을 두고 한 말인지(t-3952). 탭이 지금 그
 * 아티팩트의 현재 파일이나 번호 붙은 스냅샷을 볼 때만 말한다 — 링크를 따라 다른
 * 곳으로 갔으면 머리띠가 서 있어도 그 페이지는 아티팩트가 아니다. 본 판은 번호·
 * 불변 스냅샷·SHA-256으로, 고칠 곳은 원본으로 따로 적는다: 에이전트에게
 * 스토어의 스냅샷을 고치라고 하지 않는다. */
function artifactFeedbackSeat(tab) {
  const facts = tab?.artifact;
  if (!facts || !tab.url) return null;
  const versions = facts.versions ?? [];
  const picked = facts.version != null ? versions.find((one) => one.n === facts.version) ?? null : null;
  const onCurrent = sameFileUrl(tab.url, pathAsFileUrl(facts.path));
  const onPicked = picked !== null && sameFileUrl(tab.url, pathAsFileUrl(picked.path));
  const onVersion = picked === null ? versions.find((one) => sameFileUrl(tab.url, pathAsFileUrl(one.path))) ?? null : null;
  if (!onCurrent && !onPicked && onVersion === null) return null;
  // 발행물의 「현재 파일」은 가장 새 번호의 사본이다 — 그 번호로 말한다.
  return { facts, shown: onPicked ? picked : onVersion };
}

/* 기록할 판의 번호 — 발행물의 판을 보며 단 주석일 때만. 현재 파일은 가장 새 번호다. */
function artifactFeedbackVersion(tab) {
  const seat = artifactFeedbackSeat(tab);
  if (seat === null || seat.facts.current == null) return null;
  return seat.shown?.n ?? seat.facts.current;
}

function artifactFeedbackContext(tab) {
  const seat = artifactFeedbackSeat(tab);
  if (seat === null) return "";
  const { facts, shown } = seat;
  const lines = [t("artifacts.feedback.subject", "아티팩트 «{{title}}» ({{id}})", { title: facts.title, id: facts.id })];
  if (shown) {
    lines.push(t("artifacts.feedback.version", "본 판: 버전 {{n}} — 바꿀 수 없는 스냅샷 {{path}} · SHA-256 {{sha}}", {
      n: shown.n,
      path: shown.path,
      sha: shown.sha256 || t("artifacts.feedback.noSha", "알 수 없음"),
    }));
  } else {
    lines.push(t("artifacts.feedback.current", "본 판: 현재 파일 {{path}}", { path: facts.path }));
  }
  if (facts.current != null) {
    lines.push(facts.sourcePath
      ? t("artifacts.feedback.republish", "고칠 원본: {{source}} — 스냅샷이 아니라 이 원본을 고친 뒤 zerocode-artifact publish --file-path {{source}}로 다시 발행하면 같은 아티팩트의 새 버전이 됩니다.", { source: facts.sourcePath })
      : t("artifacts.feedback.unknownSource", "고칠 원본이 기록되지 않았습니다 — 스냅샷을 고치지 말고 zerocode-artifact read --id {{id}}의 source_path를 확인하세요.", { id: facts.id }));
  } else {
    lines.push(t("artifacts.feedback.editFile", "고칠 원본: {{source}} — 스냅샷이 아니라 이 파일을 고치세요.", { source: facts.path }));
  }
  return lines.join("\n");
}

/* 머리띠 노드(t-11959): 첫 줄은 「제목 · 피드백 N · vN · 주석 · 나란히 · 내보내기 ·
 * 공유 · Finder에서 보기」, 둘째 줄은 만든 이(에이전트 표식 · <agent>가 만듦 · 판 ·
 * 브랜치) · 프로젝트 · 버전 ⌄. 브라우저 판과 파일 뷰가 같은 조립기로 짓고
 * `paintArtifactStrip`이 입힌다. 480px 아래에서는 주석 말고 다른 행동이 「⋯」
 * 한 메뉴로 접힌다 — 폭은 판마다 다르므로 창이 아니라 머리띠의 폭으로 판다. */
function artifactStripButton(className, glyph, label) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `btn artifact-strip-act ${className}`;
  button.innerHTML = icon(glyph);
  const word = document.createElement("span");
  word.dataset.i18n = label.key;
  word.textContent = label.word;
  button.appendChild(word);
  return button;
}

function artifactStripNode() {
  const strip = document.createElement("div");
  strip.className = "artifact-strip";
  strip.hidden = true;
  const head = document.createElement("div");
  head.className = "artifact-strip-head";
  const title = document.createElement("span");
  title.className = "artifact-strip-title";
  const feedback = document.createElement("span");
  feedback.className = "artifact-strip-feedback";
  feedback.hidden = true;
  const gap = document.createElement("span");
  gap.className = "artifact-strip-gap";
  const actions = document.createElement("span");
  actions.className = "artifact-strip-actions";
  const annotate = artifactStripButton("btn--primary artifact-strip-annotate", "pencil", ARTIFACT_LABELS.annotate);
  annotate.classList.add("is-primary");
  annotate.setAttribute("aria-pressed", "false");
  const compare = artifactStripButton("is-secondary artifact-strip-compare", "columns", ARTIFACT_LABELS.compare);
  const exporter = artifactStripButton("is-secondary artifact-strip-export", "download", ARTIFACT_LABELS.export);
  // 누르면 형식을 고르는 메뉴가 선다(t-18558).
  exporter.setAttribute("aria-haspopup", "menu");
  exporter.setAttribute("aria-expanded", "false");
  const share = artifactStripButton("is-secondary artifact-strip-share", "share", ARTIFACT_LABELS.share);
  const reveal = artifactStripButton("is-secondary artifact-strip-reveal", "folder-open", ARTIFACT_LABELS.reveal);
  const preferences = artifactStripButton("is-secondary artifact-strip-preferences", "settings", {
    key: "artifacts.preferences.manage", word: "선호 관리",
  });
  const more = document.createElement("button");
  more.type = "button";
  more.className = "btn artifact-strip-more";
  more.innerHTML = icon("more");
  more.dataset.i18nAria = ARTIFACT_LABELS.more.key;
  more.setAttribute("aria-label", ARTIFACT_LABELS.more.word);
  more.setAttribute("aria-haspopup", "menu");
  more.setAttribute("aria-expanded", "false");
  actions.append(annotate, compare, exporter, share, reveal, preferences, more);
  head.append(title, feedback, gap, actions);
  const meta = document.createElement("div");
  meta.className = "artifact-strip-meta";
  // 카드의 만든 이 한 줄과 같은 부품(`dressArtifactMaker`)이 입힌다.
  const maker = document.createElement("span");
  maker.className = "artifact-card-maker artifact-strip-maker";
  const mark = document.createElement("span");
  mark.className = "artifact-card-maker-mark";
  const by = document.createElement("span");
  by.className = "artifact-strip-by";
  const pane = document.createElement("span");
  pane.className = "artifact-card-maker-pane";
  const sep = document.createElement("span");
  sep.className = "artifact-card-maker-sep";
  sep.setAttribute("aria-hidden", "true");
  sep.textContent = "·";
  const branch = document.createElement("span");
  branch.className = "artifact-card-maker-branch";
  maker.append(mark, by, pane, sep, branch);
  const project = document.createElement("span");
  project.className = "artifact-strip-project";
  const versions = document.createElement("select");
  versions.className = "settings-select artifact-strip-version";
  versions.dataset.i18nAria = ARTIFACT_LABELS.versions.key;
  versions.setAttribute("aria-label", ARTIFACT_LABELS.versions.word);
  meta.append(maker, project, versions);
  // 셋째 줄(t-59665 ⑦·⑧): 새 판이 기다리거나 열기가 늦을 때만 선다 — 낱말 한 줄과 행동 하나.
  const note = document.createElement("div");
  note.className = "artifact-strip-note";
  note.hidden = true;
  note.setAttribute("role", "status");
  const noteWords = document.createElement("span");
  noteWords.className = "artifact-strip-note-words";
  const noteAct = document.createElement("button");
  noteAct.type = "button";
  noteAct.className = "artifact-strip-note-act";
  noteAct.hidden = true;
  note.append(noteWords, noteAct);
  strip.append(head, meta, note);
  return strip;
}

// 「나란히」가 곁에 세울 판: 보고 있는 판의 바로 앞 번호, 그것이 없으면(첫 판을
// 보는 중) 그 다음 번호. 보관된 판이 하나뿐이면 없다.
function artifactCompareVersion(facts) {
  const numbers = (facts?.versions ?? []).map((one) => one.n).sort((a, b) => a - b);
  if (numbers.length < 2) return null;
  const shown = facts.version ?? facts.current;
  return numbers.filter((n) => n < shown).at(-1) ?? numbers.find((n) => n !== shown) ?? null;
}

// Paint also wires cloned split-leaf surfaces. Assigned handlers replace the
// previous paint's handlers rather than stacking them.
function paintArtifactStripActions(strip) {
  const facts = strip._facts;
  const available = Boolean(artifactShownPath(facts));
  strip.querySelector(".artifact-strip-share").disabled = !available;
  strip.querySelector(".artifact-strip-reveal").disabled = !available;
  // 주석과 나란히는 브라우저 판의 것이고, 내보내기는 발행물(번호 붙은 판)의 것이다.
  const annotate = strip.querySelector(".artifact-strip-annotate");
  annotate.hidden = !strip._actions?.annotate;
  annotate.setAttribute("aria-pressed", strip._actions?.armed ? "true" : "false");
  const compare = strip.querySelector(".artifact-strip-compare");
  compare.hidden = !strip._actions?.annotate;
  compare.disabled = artifactCompareVersion(facts) === null;
  compare.dataset.tip = compare.disabled ? t("artifacts.strip.compareNone", "나란히 볼 다른 버전이 없습니다") : "";
  const exporter = strip.querySelector(".artifact-strip-export");
  exporter.hidden = facts?.current == null;
  exporter.disabled = !available;
}

function wireArtifactStrip(strip) {
  const versions = strip.querySelector(".artifact-strip-version");
  versions.onchange = () => {
    const facts = strip._facts;
    const picked = versions.value === "current"
      ? { n: null, path: facts?.path }
      : facts?.versions?.find((one) => String(one.n) === versions.value);
    if (!facts || !picked) return;
    facts.version = picked.n;
    // 판을 고른 탭은 사람이 두고 보는 탭이다(t-55370).
    keepTab(strip._tab);
    paintArtifactStripActions(strip);
    strip._onVersion?.(picked);
  };
  strip.querySelector(".artifact-strip-share").onclick = () => {
    if (strip._facts) void shareArtifact(strip._facts, strip.querySelector(".artifact-strip-share"));
  };
  // 고른 판이 번호면 그 불변 파일을 Finder에 세운다(t-3952) — 현재 파일이 아니라.
  strip.querySelector(".artifact-strip-reveal").onclick = () => {
    const facts = strip._facts;
    if (facts) {
      invoke("artifact_reveal", { id: facts.id, version: facts.version ?? facts.current ?? null })
        .catch((error) => showError(String(error)));
    }
  };
  strip.querySelector(".artifact-strip-annotate").onclick = () => strip._actions?.annotate?.();
  strip.querySelector(".artifact-strip-compare").onclick = () => {
    if (strip._tab) void compareArtifactVersions(strip._tab);
  };
  strip.querySelector(".artifact-strip-export").onclick = () => {
    if (strip._facts) void openArtifactExportMenu(strip);
  };
  strip.querySelector(".artifact-strip-more").onclick = () => void openArtifactStripMenu(strip);
  strip.querySelector(".artifact-strip-preferences").onclick = () => void openArtifactPreferences();
}

/* 접힌 머리띠의 「⋯」: 가려진 행동을 같은 순서, 같은 가능·불가능으로 한 메뉴에.
 * 「내보내기」는 형식마다 한 행으로 펴 선다(t-18558) — 메뉴 안의 메뉴 없이 한 번에 닿는다. */
async function openArtifactStripMenu(strip) {
  const more = strip.querySelector(".artifact-strip-more");
  const items = [];
  for (const button of strip.querySelectorAll(".artifact-strip-act.is-secondary")) {
    if (button.hidden) continue;
    if (!button.classList.contains("artifact-strip-export")) {
      items.push({ label: button.textContent.trim(), disabled: button.disabled, run: () => button.click() });
      continue;
    }
    for (const choice of await artifactExportChoices(strip)) {
      items.push({ ...choice, label: `${button.textContent.trim()} · ${choice.label}`, disabled: button.disabled || choice.disabled });
    }
  }
  if (items.length === 0) return;
  const box = more.getBoundingClientRect();
  openSidebarMenu(box.left, box.bottom + 4, items, more);
  more.setAttribute("aria-expanded", "true");
  const watch = new MutationObserver(() => {
    if (!sidebarMenu.hidden && menuOpener === more) return;
    more.setAttribute("aria-expanded", "false");
    watch.disconnect();
  });
  watch.observe(sidebarMenu, { attributes: true, attributeFilter: ["hidden"] });
}

/* 「나란히」(t-11959): 보고 있는 판 곁에 다른 불변 판을 세운다 — 오른쪽 이웃 그룹이
 * 있으면 그 자리, 없으면 나눠서. 두 판 모두 번호 붙은 스냅샷이고, 바뀌는 최신
 * 사본은 어느 쪽에도 서지 않는다. 그 짝이 이미 서 있으면 새로 열지 않는다. */
async function compareArtifactVersions(tab) {
  const facts = tab?.artifact;
  const other = artifactCompareVersion(facts);
  if (other === null || !facts.row) return;
  // 두 판을 나란히 세우는 사람은 이 탭을 두고 본다 — 미리보기였으면 남는 탭이 된다(t-55370).
  keepTab(tab);
  const standing = tabs.some((one) => one !== tab && one.kind === "browser"
    && one.artifact?.id === facts.id && one.artifact?.version === other);
  if (standing) return;
  try {
    await openArtifactPage(facts.row, { version: other, seat: { group: tab.pane, split: true } });
  } catch (error) {
    showError(String(error));
  }
}

/* 「내보내기」의 형식 셋(t-18558): 순서가 메뉴의 순서다. 낱말은 `t()`가 다섯 언어로 읽는다. */
const ARTIFACT_EXPORT_FORMATS = Object.freeze([
  { format: "html", key: "artifacts.strip.exportHtml", word: "HTML" },
  { format: "pdf", key: "artifacts.strip.exportPdf", word: "PDF" },
  { format: "png", key: "artifacts.strip.exportPng", word: "이미지(PNG)" },
]);
/* 그리는 중인 내보내기 — 「판 id:번호」. 같은 판을 그리는 사이 다시 누른 것은 받지 않는다. */
const artifactExporting = new Set();

/* 메뉴의 행 셋: 백엔드가 형식마다 쓸 수 있는지 답한다(`artifact_export_formats`). 이 빌드에
 * 그릴 WebKit이 없으면 PDF와 그림은 이유를 달고 꺼진다 — 추측하지 않는다. 답을 못 받으면
 * 아는 만큼만 말한다: 끄지 않고, 문이 제 이유로 거절하게 둔다. */
async function artifactExportChoices(strip) {
  let asked = [];
  try {
    const answer = await invoke("artifact_export_formats");
    asked = Array.isArray(answer) ? answer : [];
  } catch {
    asked = [];
  }
  return ARTIFACT_EXPORT_FORMATS.map((one) => {
    const off = asked.find((row) => row.format === one.format)?.available === false;
    return {
      label: t(one.key, one.word),
      disabled: off,
      title: off ? t("artifacts.strip.exportNoWebkit", "이 창에는 페이지를 그릴 WebKit이 없습니다") : "",
      run: () => (strip._facts ? exportArtifactVersion(strip._facts, one.format) : undefined),
    };
  });
}

/* 「내보내기」를 누르면 형식을 고르는 메뉴가 선다. 접혀서 단추가 자리를 잃은 좁은 머리띠에서는
 * 「⋯」 아래에 선다. */
async function openArtifactExportMenu(strip) {
  const button = strip.querySelector(".artifact-strip-export");
  const items = await artifactExportChoices(strip);
  const anchor = button.getBoundingClientRect().width > 0 ? button : strip.querySelector(".artifact-strip-more");
  const box = anchor.getBoundingClientRect();
  openSidebarMenu(box.left, box.bottom + 4, items, anchor);
  button.setAttribute("aria-expanded", "true");
  const watch = new MutationObserver(() => {
    if (!sidebarMenu.hidden && menuOpener === anchor) return;
    button.setAttribute("aria-expanded", "false");
    watch.disconnect();
  });
  watch.observe(sidebarMenu, { attributes: true, attributeFilter: ["hidden"] });
}

/* 다 쓴 내보내기가 사람에게 하는 말: 어떤 형식으로 썼는가, 그림이 상한에서 잘렸는가. */
function artifactExportedWords(done) {
  const n = done.version;
  if (done.format === "pdf") return t("artifacts.strip.exportedPdf", "버전 {{n}}을 PDF 파일로 내보냈습니다", { n });
  if (done.format !== "png") return t("artifacts.strip.exported", "버전 {{n}}을 이 기계의 파일로 내보냈습니다", { n });
  return done.truncated
    ? t("artifacts.strip.exportedPngCut", "버전 {{n}}을 이미지(PNG) 파일로 내보냈습니다 — 페이지가 길어 위쪽 {{height}}픽셀까지만 담았습니다", { n, height: done.height })
    : t("artifacts.strip.exportedPng", "버전 {{n}}을 이미지(PNG) 파일로 내보냈습니다", { n });
}

/* 「내보내기」: 폴더를 한 번 묻고, 보고 있는 불변 판을 고른 형식의 새 파일로 그 폴더에 쓴다 —
 * HTML은 복사, PDF와 그림은 창의 WebKit이 그린다(t-18558). 쓴 것은 이 기계의 파일이다 —
 * 공개 링크가 아니고, 그렇게 부르지 않는다. 그리는 데는 몇 초 걸리니 하는 중이라고 알린다. */
async function exportArtifactVersion(facts, format = "html") {
  const version = facts.version ?? facts.current;
  const kind = ARTIFACT_EXPORT_FORMATS.find((one) => one.format === format);
  if (version == null || !kind) return;
  const key = `${facts.id}:${version}`;
  if (artifactExporting.has(key)) return;
  let folder = null;
  try {
    folder = await invoke("choose_project", { start: null });
  } catch (error) {
    showError(String(error));
    return;
  }
  if (!folder) return;
  artifactExporting.add(key);
  const working = format === "html"
    ? null
    : toast(t("artifacts.strip.exporting", "내보내는 중… ({{format}})", { format: t(kind.key, kind.word) }), "", { sticky: true });
  try {
    const done = await invoke("artifact_export", { id: facts.id, version, folder, format });
    toast(artifactExportedWords(done), "", {
      aux: done.path,
      action: {
        label: t("artifacts.reveal", "Finder에서 보기"),
        run: () => invoke("artifact_export_reveal", { path: done.path }).catch((error) => showError(String(error))),
      },
    });
  } catch (error) {
    showError(String(error));
  } finally {
    artifactExporting.delete(key);
    if (working?.isConnected) closing(working, () => working.remove());
  }
}

/* 주석을 단 자리(t-14586): 초안의 맥락과 기록할 발행물·판을 전달 전에 한 번 정한다.
 * 탭이 판을 보고 있으면 그 판이다. 링크를 따라 나갔으면 먼저 스토어에 묻는다 —
 * 따라간 페이지가 스토어의 발행물(어느 판이든 현재 파일이든)이면 그 발행물의 그
 * 판이다. 아니면 떠나온 아티팩트의 떠날 때 보이던 판에 그 페이지의 주소를 붙여
 * 적는다. 아티팩트를 보인 적 없는 탭은 자리가 없다 — 기록도 맥락도 없다. `version`이
 * null이면(발행물이 아닌 페이지) 맥락만 말하고 기록하지 않는다. */
async function artifactFeedbackPlace(tab) {
  const facts = tab?.artifact;
  if (!facts || !tab.url) return null;
  if (artifactFeedbackSeat(tab) !== null) {
    return { facts, version: artifactFeedbackVersion(tab), pageUrl: null, context: artifactFeedbackContext(tab) };
  }
  const path = fileUrlPath(tab.url);
  let found = null;
  if (path !== null) {
    try {
      found = await invoke("artifact_page_at", { path });
    } catch {
      found = null;
    }
  }
  if (found?.artifact) {
    const other = artifactStripFacts(found.artifact);
    other.version = found.version ?? other.current;
    try {
      const versions = await invoke("artifact_versions", { id: other.id });
      other.versions = Array.isArray(versions) ? versions : [];
    } catch {
      other.versions = [];
    }
    // 판 목록을 못 읽었어도 스토어가 판정한 번호로 적는다 — 맥락은 제목만 선다.
    const view = { artifact: other, url: tab.url };
    const context = artifactFeedbackContext(view)
      || t("artifacts.feedback.subject", "아티팩트 «{{title}}» ({{id}})", { title: other.title, id: other.id });
    return { facts: other, version: other.version, pageUrl: null, context };
  }
  const left = facts.version ?? facts.current;
  const context = left == null
    ? t("artifacts.feedback.followedFrom", "주석을 단 페이지: {{url}} — 아티팩트 «{{title}}» ({{id}})에서 링크를 따라간 페이지이며, 이 아티팩트의 파일이 아닙니다.", { url: tab.url, title: facts.title, id: facts.id })
    : t("artifacts.feedback.followed", "주석을 단 페이지: {{url}} — 아티팩트 «{{title}}» ({{id}})의 버전 {{n}}에서 링크를 따라간 페이지이며, 이 아티팩트의 파일이 아닙니다.", { url: tab.url, title: facts.title, id: facts.id, n: left });
  return { facts, version: left, pageUrl: tab.url, context };
}

let artifactPreferencesPanel = null;

async function openArtifactPreferences(feedback = null) {
  artifactPreferencesPanel?.close();
  const root = activeWorktreePath;
  const opener = document.activeElement;
  const panel = document.createElement("section");
  panel.className = "note-pop artifact-preferences-panel";
  panel.setAttribute("role", "dialog");
  panel.setAttribute("aria-label", t("artifacts.preferences.manage", "선호 관리"));
  panel.setAttribute("popover", "manual");
  const heading = document.createElement("header");
  const title = document.createElement("strong");
  title.textContent = t("artifacts.preferences.manage", "선호 관리");
  const close = document.createElement("button");
  close.type = "button";
  close.className = "btn";
  close.textContent = t("artifacts.preferences.close", "닫기");
  heading.append(title, close);
  const explanation = document.createElement("p");
  explanation.textContent = t("artifacts.preferences.about", "주석 전달은 일회성입니다. 따로 저장한 선호만 자동 메모리를 켠 zo의 다음 요청에 적용됩니다. 현재 요청이 저장된 선호보다 우선합니다.");
  const status = document.createElement("p");
  status.className = "artifact-preferences-status";
  status.setAttribute("role", "status");
  status.setAttribute("aria-live", "polite");
  const list = document.createElement("div");
  list.className = "artifact-preferences-list";
  panel.append(heading, explanation);
  let snapshot = null;
  let busy = false;
  let text = null;
  let scope = null;
  let save = null;
  const current = () => artifactPreferencesPanel?.node === panel && panel.isConnected;
  const sameProject = () => activeWorktreePath === root;
  const fail = (error) => { if (current()) status.textContent = String(error); };
  const refreshControls = () => {
    if (text) text.disabled = busy;
    if (scope) scope.disabled = busy;
    if (save) save.disabled = busy || snapshot === null || !text.value.trim()
      || (scope.value === "project" && !snapshot.projectKey);
    for (const button of list.querySelectorAll("button")) button.disabled = busy;
  };
  const show = (next) => {
    if (!current()) return;
    if (!sameProject()) {
      fail(t("artifacts.preferences.projectChanged", "작업공간이 바뀌었습니다. 이 창을 닫고 다시 열어 주세요."));
      return;
    }
    if (!next || !Array.isArray(next.entries)) throw new Error(t("artifacts.preferences.unavailable", "저장된 선호를 읽을 수 없습니다."));
    snapshot = next;
    list.replaceChildren();
    for (const entry of next.entries) {
      const row = document.createElement("article");
      const words = document.createElement("p");
      words.textContent = entry.text;
      const origin = document.createElement("small");
      const where = entry.scope?.kind === "personal"
        ? t("artifacts.preferences.personal", "개인 — 이 기기의 모든 프로젝트")
        : t("artifacts.preferences.project", "이 프로젝트 — 작업트리 공유");
      origin.textContent = `${where} · ${entry.origin?.artifactId ?? ""} · v${entry.origin?.version ?? "?"}`;
      if (entry.origin?.followedLink) origin.textContent += ` · ${t("artifacts.preferences.followed", "연결된 페이지의 피드백")}`;
      const revoke = document.createElement("button");
      revoke.type = "button";
      revoke.className = "btn";
      revoke.textContent = t("artifacts.preferences.revoke", "철회");
      revoke.addEventListener("click", async () => {
        if (busy) return;
        if (!sameProject()) return fail(t("artifacts.preferences.projectChanged", "작업공간이 바뀌었습니다. 이 창을 닫고 다시 열어 주세요."));
        busy = true; refreshControls();
        try {
          show(await invoke("artifact_preference_revoke", { id: entry.id }));
          if (current() && sameProject()) status.textContent = t("artifacts.preferences.revoked", "선호를 철회했습니다. 원래 피드백 기록은 유지됩니다.");
        } catch (error) { fail(error); }
        finally { busy = false; if (current()) refreshControls(); }
      });
      row.append(words, origin, revoke);
      list.append(row);
    }
    if (!next.entries.length) {
      const empty = document.createElement("p");
      empty.textContent = t("artifacts.preferences.empty", "이 프로젝트에 적용할 저장된 선호가 없습니다.");
      list.append(empty);
    }
    refreshControls();
  };
  if (feedback) {
    const form = document.createElement("form");
    const label = document.createElement("label");
    label.textContent = t("artifacts.preferences.text", "앞으로도 적용할 선호를 한 문장으로 직접 적어 주세요");
    text = document.createElement("input");
    text.type = "text";
    text.autocomplete = "off";
    text.name = "preference";
    text.addEventListener("input", refreshControls);
    label.append(text);
    const scopeLabel = document.createElement("label");
    scopeLabel.textContent = t("artifacts.preferences.scope", "적용 범위");
    scope = document.createElement("select");
    scope.name = "scope";
    for (const [value, word] of [
      ["project", t("artifacts.preferences.project", "이 프로젝트 — 작업트리 공유")],
      ["personal", t("artifacts.preferences.personal", "개인 — 이 기기의 모든 프로젝트")],
    ]) {
      const option = document.createElement("option");
      option.value = value; option.textContent = word;
      scope.append(option);
    }
    scope.addEventListener("change", refreshControls);
    scopeLabel.append(scope);
    save = document.createElement("button");
    save.type = "submit";
    save.className = "btn btn--primary";
    save.textContent = t("artifacts.preferences.save", "선호로 저장");
    form.append(label, scopeLabel, save);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (busy || !snapshot) return;
      if (!sameProject()) return fail(t("artifacts.preferences.projectChanged", "작업공간이 바뀌었습니다. 이 창을 닫고 다시 열어 주세요."));
      const preference = text.value.trim();
      if (!preference || new TextEncoder().encode(preference).length > snapshot.maxTextBytes
        || /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/u.test(preference)) {
        return fail(t("artifacts.preferences.invalid", "선호는 허용 길이 이내의 한 문장이어야 합니다."));
      }
      busy = true; refreshControls();
      try {
        show(await invoke("artifact_preference_save", {
          feedback, text: preference, scope: scope.value, expectedProject: snapshot.projectKey,
        }));
        if (current() && sameProject()) {
          text.value = "";
          status.textContent = t("artifacts.preferences.saved", "선호를 저장했습니다. zo의 다음 요청부터 기억 문맥에 반영됩니다.");
        }
      } catch (error) { fail(error); }
      finally { busy = false; if (current()) refreshControls(); }
    });
    panel.append(form);
  }
  panel.append(status, list);
  const position = () => {
    panel.style.left = `${Math.max(12, (innerWidth - Math.min(460, innerWidth - 24)) / 2)}px`;
    panel.style.top = "48px";
  };
  const dismiss = () => {
    document.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("resize", position);
    if (artifactPreferencesPanel?.node === panel) artifactPreferencesPanel = null;
    panel.remove();
    syncBrowserPanes();
    if (opener?.isConnected) opener.focus?.({ preventScroll: true });
  };
  const outside = (event) => { if (!panel.contains(event.target)) dismiss(); };
  close.addEventListener("click", dismiss);
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dismiss(); }
  });
  artifactPreferencesPanel = { node: panel, close: dismiss };
  document.body.append(panel);
  position(); showing(panel); syncBrowserPanes();
  document.addEventListener("pointerdown", outside, true);
  window.addEventListener("resize", position);
  refreshControls();
  (text ?? close).focus();
  try { show(await invoke("artifact_preferences")); }
  catch (error) { fail(error); }
}

/* 주석을 사람이 고른 판에 초안으로 넣은 뒤, 그 묶음을 `place`(`artifactFeedbackPlace`)
 * 가 정한 발행물의 기록에 남긴다(t-11959, t-14586). 기록이 실패해도 초안은 이미
 * 판에 있다: 그 사실만 말한다. */
async function recordArtifactFeedback(place, notes, recipient) {
  if (place == null || place.version == null || !recipient || notes.length === 0) return;
  const { facts, version, pageUrl } = place;
  const feedback = {
    id: facts.id,
    version,
    items: notes.map((one) => ({ selector: String(one.selector ?? ""), comment: String(one.comment ?? "") })),
    recipient: { pane: `term-${recipient.term}`, agent: recipient.agent },
  };
  if (pageUrl) feedback.page_url = pageUrl;
  try {
    const summary = await invoke("artifact_feedback_record", { feedback });
    for (const held of tabs) {
      if (held.artifact?.id !== facts.id) continue;
      held.artifact.feedbackCount = summary.count;
      held.artifact.feedbackVersion = summary.version ?? null;
      if (stillShowing(held)) paintBrowserView(held);
    }
    const row = artifactRows.get(facts.id);
    if (row) {
      row.feedback_count = summary.count;
      row.feedback_version = summary.version ?? null;
    }
    toast(t("artifacts.preferences.offer", "주석을 전달하고 기록했습니다. 지속할 선호는 별도로 저장할 수 있습니다."), "", {
      action: {
        label: t("artifacts.preferences.remember", "선호로 기억"),
        run: () => void openArtifactPreferences(feedback),
      },
    });
  } catch (error) {
    showError(String(error));
  }
}

/* 번호는 항상 그 스냅샷을 연다. 현재 파일은 번호와 구별된 선택지다. */
function paintArtifactStrip(strip, tab, onVersion, actions = null) {
  if (!strip) return;
  const facts = tab?.artifact ?? null;
  strip.hidden = facts === null;
  strip._facts = facts;
  strip._tab = tab;
  strip._onVersion = onVersion;
  strip._actions = actions;
  if (facts === null) return;
  wireArtifactStrip(strip);
  applyLocale(strip);
  strip.querySelector(".artifact-strip-title").textContent = facts.title;
  strip.querySelector(".artifact-strip-by").textContent = facts.agent
    ? t("artifacts.strip.by", "{{agent}}가 만듦", { agent: facts.agent })
    : "";
  dressArtifactMaker(strip.querySelector(".artifact-strip-maker"), facts.origin ?? {});
  const feedback = strip.querySelector(".artifact-strip-feedback");
  const said = facts.feedbackCount ?? 0;
  feedback.hidden = said === 0;
  feedback.textContent = said === 0 ? "" : facts.feedbackVersion == null
    ? t("artifacts.feedbackCount", "피드백 {{n}}", { n: said })
    : t("artifacts.strip.feedback", "피드백 {{n}} · v{{version}}", { n: said, version: facts.feedbackVersion });
  feedback.dataset.tip = said === 0 ? "" : t("artifacts.strip.feedbackTip", "이 페이지에 전달한 주석 묶음 {{n}}개 — 마지막은 버전 {{version}}에 달렸습니다", {
    n: said,
    version: facts.feedbackVersion ?? "?",
  });
  // 출처에 프로젝트가 없으면 이름이 워크트리 폴더에서 온다 — 만든 이 줄의 브랜치가
  // 이미 그 이름이면 두 번 말하지 않는다.
  const branch = artifactBranchWord(facts.origin ?? {});
  strip.querySelector(".artifact-strip-project").textContent = facts.project === branch ? "" : facts.project;
  const select = strip.querySelector(".artifact-strip-version");
  const paintVersions = () => {
    const held = facts.versions ?? [];
    select.replaceChildren();
    if (facts.current == null) {
      const current = document.createElement("option");
      current.value = "current";
      current.textContent = t("artifacts.strip.current", "현재 파일");
      select.appendChild(current);
    }
    for (const one of held) {
      const option = document.createElement("option");
      option.value = String(one.n);
      option.textContent = t("artifacts.strip.version", "버전 {{n}}", { n: one.n });
      select.appendChild(option);
    }
    // Retention may remove the selected snapshot while its bytes remain on
    // screen. Keep its label, disabled, until the person picks another view.
    if (facts.version != null && !held.some(one => one.n === facts.version)) {
      const selected = document.createElement("option");
      selected.value = String(facts.version);
      selected.textContent = t("artifacts.strip.version", "버전 {{n}}", { n: facts.version });
      selected.disabled = true;
      select.appendChild(selected);
    }
    select.value = String(facts.version ?? "current");
    select.disabled = select.options.length < 2;
    paintArtifactStripActions(strip);
  };
  paintVersions();
  paintArtifactStripNote(strip, tab);
  if (facts.versionsGeneration !== artifactVersionsGeneration && facts.versionsRequest !== artifactVersionsGeneration) {
    const generation = artifactVersionsGeneration;
    facts.versionsRequest = generation;
    invoke("artifact_versions", { id: facts.id })
      .then((rows) => {
        if (generation !== artifactVersionsGeneration) return;
        facts.versions = Array.isArray(rows) ? rows : [];
        facts.versionsGeneration = generation;
        if (strip._facts === facts) paintVersions();
      })
      .catch(() => {})
      .finally(() => {
        if (facts.versionsRequest === generation) facts.versionsRequest = null;
      });
  }
}

/* Claude 공유 요청은 받을 판을 명시적으로 고른 뒤 초안으로 남긴다.
 * 이미 선택한 불변 버전을 사용하며, 새 판에서도 자동 전송하지 않는다. */
async function shareArtifact(facts, button) {
  const path = artifactShownPath(facts);
  if (!path) return;
  await openSendToAgent(
    button,
    t("artifacts.shareDraft", "이 파일을 claude.ai 아티팩트로 올려 줘: {{path}}", { path }),
    null,
    { submit: false, agent: "claude" },
  );
}

/* 「새 아티팩트」: 받을 에이전트를 사람이 「보낼 곳」 고르개에서 고른다(t-3952) —
 * 도는 판이든 새 에이전트든. 초안은 입력줄에 머물고 Enter는 사람의 몫이며, 초안은
 * 어느 에이전트든 이 창의 갤러리에 닿는 문(`zerocode-artifact publish`)을 적는다. */
async function draftNewArtifact(button, prompt = null) {
  await openSendToAgent(
    button,
    prompt ?? t("artifacts.newDraft", "HTML 한 페이지 아티팩트를 만들어 zerocode-artifact publish --file-path <절대 경로.html>로 이 창의 갤러리에 발행하고 id와 버전을 알려 줘. 만들 것: "),
    null,
    { submit: false },
  );
}

/* 초점 있는 에이전트 판 — 앞에 선 터미널 탭의 활성 판, 없으면 무대의 다른
 * 리프에 선 터미널 탭, 없으면 이 워크트리의 터미널 탭 — 중 에이전트가 앉은
 * 후보를 모은다. `wanted`를 주면 그 에이전트의 판만 돌려준다. */
function artifactDraftSeats(wanted = null) {
  const candidates = [];
  const front = currentTab();
  if (front?.kind === "term") candidates.push(activePaneOf(front));
  for (const index of groups.keys()) {
    const on = activeTabIn(index);
    if (on?.kind === "term") candidates.push(activePaneOf(on));
  }
  for (const tab of tabs) {
    if (tab.kind === "term" && tab.worktree === activeWorktreePath) candidates.push(activePaneOf(tab), ...paneLeaves(tab.layout));
  }
  const seats = [];
  for (const term of new Set(candidates)) {
    if (term === null || term === undefined) continue;
    const agent = paneSessions.get(term)?.agent ?? paneAgents.get(term) ?? null;
    if (!agent) continue;
    if (wanted !== null && agent !== wanted) continue;
    const tab = tabOfTerm(term);
    if (tab) seats.push({ term, agent, tab });
  }
  return seats;
}

/* 초안을 판의 입력줄에 넣고 그 판을 앞으로 — 보내지는 않는다: 사람이 읽고 고치고
 * Enter를 친다. 붙여넣기는 컴포저와 같은 문(`term_paste`)이다. */
async function draftIntoAgentPane(seat, text, options = {}) {
  const origin = currentTab();
  if (!artifactDraftSeats().some(current => current.term === seat.term && current.agent === seat.agent && current.tab === seat.tab)) return false;
  try {
    await invoke("term_paste", { term: seat.term, text });
  } catch (error) {
    showError(String(error));
    return false;
  }
  const tab = tabOfTerm(seat.term);
  if (tab && tab === seat.tab && currentTab() === origin && (options.shouldFocus?.() ?? true)) {
    setActiveTab(tab.id);
    setActivePane(tab, seat.term);
  }
  return true;
}

/* ---- 새 발행: 「새 N」, 상태 줄 한 줄, 만든 판 옆 (t-11958) ---------------
 *
 * 문이 발행을 마치면 백엔드가 그 행을 `artifacts:published`로 보낸다. 창은 그
 * 행 하나로 정한다:
 *   - 이미 열린 탭이 그 아티팩트면(다시 발행) 그 탭이 제자리에서 바뀐다 — 판을
 *     새로 나누지 않는다.
 *   - 사람이 보고 있는 판의 첫 발행(v1)은, 워커가 아니고 설정이 켜져 있으면,
 *     그 판 옆에 열린다. 판이 좁으면(720px 미만) 나누지 않고 같은 그룹의 탭이다.
 *   - 나머지는 「새 N」만 올린다 — 만든 판의 탭과 사이드바의 「아티팩트」. 만든
 *     판이 화면에 없고 워커가 아니면 상태 표시줄에 한 줄이 선다.
 * 본 것은 이 창의 로컬 저장소에 남는다: 다시 읽어도 「새 N」은 사람이 열어 볼
 * 때까지 선다. 출처는 표지일 뿐이라 이 판정은 무엇도 허락하지 않는다. */
const ARTIFACT_UNSEEN_KEY = "zerocode.artifacts.unseen.v1";
const ARTIFACT_HINT_KEY = "zerocode.artifacts.beside-hint.v1";
// 저장소가 끝없이 자라지 않게 — 가장 오래된 것부터 잊는다.
const ARTIFACT_UNSEEN_MAX = 200;
// 표식 위의 수는 두 자리까지 — 그 너머는 「99+」(표식 하나의 폭은 24px다).
const ARTIFACT_UNSEEN_MARK_MAX = 99;
// 「새」는 요즘 것의 말이다 — 이보다 오래 열지 않은 발행은 조용히 내려간다(지난 창이 남긴 수가 끝없이 쌓이지 않게).
const ARTIFACT_UNSEEN_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;

// 저장소에서 읽은 값은 남이 쓴 것일 수 있다 — 글자가 아니면 없는 것이다.
function artifactUnseenText(value) {
  return typeof value === "string" ? value : null;
}

function artifactUnseenEntry(value) {
  const id = artifactUnseenText(value?.id);
  if (!id) return null;
  return {
    id,
    version: Number.isInteger(value.version) ? value.version : null,
    title: artifactUnseenText(value.title) ?? "",
    pane: artifactUnseenText(value.pane),
    agent: artifactUnseenText(value.agent),
    worker: artifactUnseenText(value.worker),
    at: Number.isFinite(value.at) ? value.at : 0,
  };
}

function loadArtifactUnseen() {
  try {
    const held = JSON.parse(localStorage.getItem(ARTIFACT_UNSEEN_KEY) ?? "[]");
    const fresh = Date.now() - ARTIFACT_UNSEEN_MAX_AGE_MS;
    const rows = (Array.isArray(held) ? held : []).map(artifactUnseenEntry).filter((one) => one && one.at >= fresh);
    return new Map(rows.map((one) => [one.id, one]));
  } catch {
    return new Map();
  }
}

// id → 아직 아무도 열지 않은 발행. 순서가 곧 도착 순서다.
let artifactUnseen = loadArtifactUnseen();
// 상태 표시줄이 지금 말하는 발행의 행, 없으면 null.
let artifactNoticeRow = null;

function saveArtifactUnseen() {
  try {
    localStorage.setItem(ARTIFACT_UNSEEN_KEY, JSON.stringify([...artifactUnseen.values()]));
  } catch {
    // 저장소가 막혀도 이 창이 떠 있는 동안의 「새 N」은 선다.
  }
}

function rememberArtifactUnseen(row) {
  artifactUnseen.delete(row.id);
  artifactUnseen.set(row.id, artifactUnseenEntry({
    id: row.id,
    version: row.version,
    title: row.title,
    pane: row.origin?.pane,
    agent: row.origin?.agent,
    worker: row.origin?.worker,
    at: row.modified_ms,
  }));
  while (artifactUnseen.size > ARTIFACT_UNSEEN_MAX) artifactUnseen.delete(artifactUnseen.keys().next().value);
  saveArtifactUnseen();
  paintArtifactUnseen();
}

function markArtifactSeen(id) {
  if (artifactNoticeRow?.id === id) hideArtifactNotice();
  if (!artifactUnseen.delete(id)) return;
  saveArtifactUnseen();
  paintArtifactUnseen();
}

/* 이 탭의 판들이 발행하고 아직 열리지 않은 수 — 탭 줄이 그릴 때마다 묻는다.
 * 판 번호는 기동마다 새로 나오므로 `artifactMakerTerm`과 같은 물음으로 잇는다. */
function artifactUnseenOnTab(tab) {
  if (artifactUnseen.size === 0 || tab.kind !== "term") return 0;
  const leaves = paneLeaves(tab.layout);
  let count = 0;
  for (const one of artifactUnseen.values()) {
    const term = artifactMakerTerm({ origin: { pane: one.pane }, modified_ms: one.at });
    if (term !== null && leaves.includes(term)) count += 1;
  }
  return count;
}

/* 「새 N」 알약 — 판 탭과 사이드바가 같은 조립기로 짓는다. 수가 없으면 떠난다. */
function paintArtifactUnseenPill(host, className, count, tip, before = null) {
  let pill = host.querySelector(`:scope > .${className}`);
  if (count === 0) {
    pill?.remove();
    return;
  }
  if (!pill) {
    pill = document.createElement("span");
    pill.className = `artifact-new ${className}`;
    if (before) before.after(pill);
    else host.appendChild(pill);
  }
  const words = t("artifacts.unseen", "새 {{n}}", { n: count });
  if (pill.textContent !== words) pill.textContent = words;
  if (pill.dataset.tip !== tip) pill.dataset.tip = tip;
  // 접힌 사이드바의 표식 위에서는 낱말이 설 자리가 없어 수만 선다(CSS가 `data-n`을 그린다).
  const n = count > ARTIFACT_UNSEEN_MARK_MAX ? `${ARTIFACT_UNSEEN_MARK_MAX}+` : String(count);
  if (pill.dataset.n !== n) pill.dataset.n = n;
}

/* 탭 줄은 창이 이름을 바꾸는 프레임마다 그린다 — 새 것이 없고 알약도 없던
 * 탭은 문서를 묻지도 않고 지나간다. 마지막으로 그린 낱말(언어가 바뀌어도
 * 다시 그리도록 수가 아니라 낱말)은 노드가 든다. */
function paintTabUnseen(node, tab) {
  const count = artifactUnseenOnTab(tab);
  const words = count === 0 ? "" : t("artifacts.unseen", "새 {{n}}", { n: count });
  if (words === (node._unseen ?? "")) return;
  node._unseen = words;
  paintArtifactUnseenPill(node, "tab-new", count,
    t("artifacts.unseenTab", "이 판이 발행하고 아직 열지 않은 페이지 {{n}}개", { n: count }),
    node.querySelector(".tab-label"));
}

function paintArtifactUnseenNav() {
  const count = artifactUnseen.size;
  paintArtifactUnseenPill(el("nav-artifacts"), "nav-new", count,
    t("artifacts.unseenNav", "아직 열지 않은 새 페이지 {{n}}개", { n: count }));
}

function paintArtifactUnseen() {
  paintArtifactUnseenNav();
  renderTabs();
  // 서 있는 갤러리도 따라간다 — 카드의 「새」와 머리의 「모두 읽음」.
  const tab = artifactsTab();
  if (!tab || !stillShowing(tab)) return;
  const view = docHost(tab.pane, ARTIFACTS_TAB.kind);
  if (!view?._artifactsWired) return;
  paintArtifactUnseenClear(view);
  paintArtifactCards(view);
}

/* 「모두 읽음」 — 남은 「새」를 한 번에 내린다. 상태 줄의 알림도 함께 내려간다. */
function clearArtifactUnseen() {
  if (artifactUnseen.size === 0) return;
  hideArtifactNotice();
  artifactUnseen.clear();
  saveArtifactUnseen();
  paintArtifactUnseen();
}

/* 만든 판이 지금 사람의 화면에 서 있는가: 그 셸이 무대에 드러나 있고, 무대를
 * 덮는 페이지(설정·작업 등)가 없고, 창이 가려지지 않았다. */
function artifactTermShown(term) {
  const view = termViews.get(term);
  if (!view || !termShown(view)) return false;
  if (document.visibilityState === "hidden") return false;
  return !stagePagesCover();
}

/* 탭이 지금 제 그룹의 앞에 서 있는가 — 다시 발행이 그 자리에서 바뀐 것을 사람이
 * 본 것으로 칠 수 있는지. */
function artifactTabShown(tab) {
  return stageGroups().includes(tab.pane) && activeTabIn(tab.pane)?.id === tab.id && !stagePagesCover();
}

/* 열고 있는 중인 발행 — 같은 아티팩트를 두 길(발행 소식의 자동 열기, 「그림·페이지로 설명」이
 * 만든 페이지를 여는 길)이 한꺼번에 열려 해도 탭은 하나다. */
const artifactBesideOpening = new Set();

/* 발행한 판 옆에 연다. 그 판이 이 체크아웃에 서 있을 때만 옆이고, 아니면 여는
 * 길은 갤러리의 「열기」와 같다. 오른쪽에 이미 이웃 그룹이 있으면 그 자리가
 * 옆이다 — 아무것도 새로 나누지 않는다. 이웃이 없을 때만 나누고, 그 판이 좁으면
 * (그 셸이 지금 입은 폭) 나누는 대신 같은 그룹의 탭이다. */
async function openArtifactBeside(row, maker, options = {}) {
  if (artifactBesideOpening.has(row.id)) return true;
  artifactBesideOpening.add(row.id);
  try {
    return await openArtifactBesideOnce(row, maker, options);
  } finally {
    artifactBesideOpening.delete(row.id);
  }
}

async function openArtifactBesideOnce(row, maker, { hint = null } = {}) {
  const tab = maker === null ? null : tabOfTerm(maker);
  let seat = null;
  if (tab && (tab.worktree ?? activeWorktreePath) === activeWorktreePath && stageGroups().includes(tab.pane)) {
    const width = termViews.get(maker)?.host?.getBoundingClientRect().width ?? 0;
    const neighbour = stageRightOf(stageTree(), tab.pane).seat !== null;
    seat = { group: tab.pane, split: neighbour || width >= STAGE_BESIDE_MIN_PX };
  }
  try {
    return await openArtifactPage(row, { seat, hint });
  } catch (error) {
    showError(String(error));
    return true;
  }
}

/* 다시 발행: 그 아티팩트를 든 탭이 선 자리에서 새 판으로 바뀐다. 사람이 지난
 * 번호를 골라 보고 있으면 그 선택을 넘어 가지 않는다 — 고르개에 새 번호만 선다. */
function refreshArtifactTab(tab, row, { force = false } = {}) {
  const held = tab.artifact;
  const picked = held.version != null && held.current != null && held.version !== held.current;
  // 무거운 발행물은 저절로 바꾸지 않는다(t-59665 ⑦): 머리띠에 「최신으로」가 서고, 사람이 누를 때
  // 바뀐다. 지난 번호를 골라 보는 탭은 전처럼 고르개에 새 번호만 선다.
  if (!force && !picked && artifactRepublishIsHeavy(row)) {
    held.pending = row;
    if (stillShowing(tab)) paintBrowserView(tab);
    return;
  }
  const facts = artifactStripFacts(row);
  facts.hint = held.hint;
  if (picked) facts.version = held.version;
  tab.artifact = facts;
  if (picked) {
    if (stillShowing(tab)) paintBrowserView(tab);
    return;
  }
  // 새 판도 그 번호의 불변 스냅샷으로 선다(t-11959) — 머리띠가 「버전 N」이라 말하는
  // 판이 바뀌는 최신 사본이면 미리보기와 Finder와 주석이 서로 다른 것을 가리킨다.
  // 목록을 못 읽을 때만 최신 사본으로 간다: 지난 판을 띄워 두는 것보다 낫다. 바꾸는
  // 길은 읽던 자리를 지키는 `swapArtifactTab`이다(t-59665 ⑦).
  invoke("artifact_versions", { id: row.id })
    .then((versions) => {
      if (tab.artifact !== facts) return;
      facts.versions = Array.isArray(versions) ? versions : [];
      const kept = facts.versions.find((one) => one.n === facts.version);
      void swapArtifactTab(tab, facts, kept?.path ?? row.path);
    })
    .catch(() => {
      if (tab.artifact === facts) void swapArtifactTab(tab, facts, row.path);
    });
}

function noteArtifactPublished(row) {
  if (!row || typeof row.id !== "string" || row.kind !== "page" || isPopout) return;
  const open = tabs.filter((one) => one.kind === "browser" && one.artifact?.id === row.id);
  if (open.length > 0) {
    for (const tab of open) refreshArtifactTab(tab, row);
    if (open.some(artifactTabShown)) markArtifactSeen(row.id);
    else rememberArtifactUnseen(row);
    return;
  }
  const maker = artifactMakerTerm(row);
  const worker = Boolean(row.origin?.worker);
  const shown = maker !== null && artifactTermShown(maker);
  if (!worker && shown && row.version === 1 && artifactsAutoOpenBeside) {
    void openArtifactBeside(row, maker, { hint: artifactHintDismissed() ? null : "opened" });
    return;
  }
  rememberArtifactUnseen(row);
  if (!worker && !shown) showArtifactNotice(row, maker);
}

/* ---- 상태 표시줄의 한 줄 — 떠 있는 상자가 아니다(디자인 검토: 알림 상자가
 * 미리보기를 가렸다). 가장 새 발행 하나만 말하고, 열거나 닫거나 그 페이지를
 * 다른 길로 열면 내려간다. */
function artifactNoticeNode() {
  let node = el("sb-artifact-notice");
  if (node) return node;
  node = document.createElement("span");
  node.className = "sb-item sb-artifact-notice";
  node.id = "sb-artifact-notice";
  node.setAttribute("role", "status");
  node.hidden = true;
  node.innerHTML = icon("ft-file-box");
  const words = document.createElement("span");
  words.className = "sb-artifact-notice-words";
  const open = document.createElement("button");
  open.type = "button";
  open.className = "sb-button sb-artifact-notice-open";
  const close = document.createElement("button");
  close.type = "button";
  close.className = "sb-button sb-artifact-notice-close";
  close.innerHTML = icon("x");
  node.append(words, open, close);
  open.addEventListener("click", () => {
    const row = artifactNoticeRow;
    if (!row) return;
    hideArtifactNotice();
    const maker = artifactMakerTerm(row);
    const tab = maker === null ? null : tabOfTerm(maker);
    if (tab && (tab.worktree ?? activeWorktreePath) === activeWorktreePath) {
      leavePagesForStage();
      setActiveTab(tab.id);
      setActivePane(tab, maker);
    }
    void openArtifactBeside(row, maker);
  });
  close.addEventListener("click", hideArtifactNotice);
  document.querySelector(".statusbar .sb-spacer").before(node);
  return node;
}

function showArtifactNotice(row, maker) {
  const node = artifactNoticeNode();
  artifactNoticeRow = row;
  const who = row.origin?.agent ? agentName(row.origin.agent) : t("artifacts.notice.someone", "에이전트");
  node.querySelector(".sb-artifact-notice-words").textContent =
    t("artifacts.notice.published", "{{who}} · ‘{{title}}’ 발행", { who, title: row.title });
  const open = node.querySelector(".sb-artifact-notice-open");
  open.textContent = maker === null
    ? t("artifacts.notice.open", "열기")
    : t("artifacts.notice.beside", "옆에 열기");
  const close = node.querySelector(".sb-artifact-notice-close");
  const closing = t("artifacts.notice.close", "알림 닫기");
  close.setAttribute("aria-label", closing);
  close.dataset.tip = closing;
  node.hidden = false;
}

function hideArtifactNotice() {
  artifactNoticeRow = null;
  const node = el("sb-artifact-notice");
  if (node) node.hidden = true;
}

/* ---- 머리띠 아래 안내 한 줄: 저절로 옆에 열었을 때만 선다. 거기서 자동 열기를
 * 끄고 되돌릴 수 있고, ✕로 닫으면 다음 자동 열기부터 서지 않는다. */
function artifactHintDismissed() {
  try {
    return localStorage.getItem(ARTIFACT_HINT_KEY) === "dismissed";
  } catch {
    return false;
  }
}

function artifactHintNode() {
  const hint = document.createElement("div");
  hint.className = "artifact-hint";
  hint.setAttribute("role", "status");
  hint.hidden = true;
  const words = document.createElement("span");
  words.className = "artifact-hint-words";
  const act = document.createElement("button");
  act.type = "button";
  act.className = "artifact-hint-act";
  const close = document.createElement("button");
  close.type = "button";
  close.className = "icon-btn artifact-hint-close";
  close.innerHTML = icon("x");
  hint.append(words, act, close);
  return hint;
}

function paintArtifactHint(hint, tab) {
  if (!hint) return;
  const facts = tab?.artifact ?? null;
  const state = facts?.hint ?? null;
  hint.hidden = state === null;
  if (state === null) return;
  const repaint = () => {
    if (stillShowing(tab)) paintBrowserView(tab);
  };
  hint.querySelector(".artifact-hint-words").textContent = state === "off"
    ? t("artifacts.hint.off", "자동 열기를 껐습니다. 새 발행은 판 탭의 「새 N」으로만 알립니다.")
    : t("artifacts.hint.opened", "처음 발행이라 만든 판 옆에 열었습니다. 다시 발행하면 이 자리에서 바뀝니다.");
  const act = hint.querySelector(".artifact-hint-act");
  act.textContent = state === "off"
    ? t("artifacts.hint.undo", "되돌리기")
    : t("artifacts.hint.stop", "자동으로 열지 않기");
  act.onclick = () => {
    const on = facts.hint === "off";
    facts.hint = on ? "opened" : "off";
    commitArtifactsAutoOpen(on);
    repaint();
  };
  const close = hint.querySelector(".artifact-hint-close");
  const closing = t("artifacts.hint.close", "안내 닫기");
  close.setAttribute("aria-label", closing);
  close.dataset.tip = closing;
  close.onclick = () => {
    facts.hint = null;
    try {
      localStorage.setItem(ARTIFACT_HINT_KEY, "dismissed");
    } catch {
      // 이 탭에서는 닫혔다. 다음 자동 열기에 다시 설 뿐이다.
    }
    repaint();
  };
}

/* ---- 2단계 B(t-59665) ④: 덮개 그림 ----------------------------------------------
 *
 * 네이티브 판은 창의 DOM 위에 뜨므로 메뉴·고르개가 페이지 위에 서려면 판이 눕는다
 * (`browserCovered`·`syncBrowserPanes`). 눕는 동안 그 자리는 빈 사각형이었다. 이제 아티팩트
 * 페이지의 판은 눕기 전에 제 그림을 한 장 찍고 — 창의 판 캡처 문 `browser_snapshot`, 마크업
 * 편집기가 쓰는 그 문이고 그 문의 검사(이 창이 만든 판인가)도 그대로다, 새 길은 없다 — 그
 * 그림이 판의 자리(`.browser-body`)에 선다. 판이 다시 서면 그림은 한 프레임 뒤에 걷힌다:
 * 판이 먼저 제 그림을 올리고 덮개가 떠나야 깜빡임이 없다. 찍지 못하면(판이 아직 없거나
 * 문이 거절) 전처럼 빈 자리다 — 메뉴는 그래도 선다. */
function artifactShadeOf(host, make = false) {
  const body = host?.querySelector(".browser-body");
  if (!body) return null;
  let shade = body.querySelector(":scope > .artifact-shade");
  if (!shade && make) {
    shade = document.createElement("img");
    shade.className = "artifact-shade";
    shade.alt = "";
    shade.hidden = true;
    body.appendChild(shade);
  }
  return shade;
}

/* 눕는 판이 덮개를 원하는가: 아티팩트 페이지의 판이, 제 탭이 앞에 선 채(사람이 그 자리를 보는
 * 채) 덮개 아래 눕거나(④) 새 판을 준비하느라 눕을 때(⑦). 마크업과 연결 실패는 그 자리에 제
 * 상자가 서므로 아니다. */
function artifactShadeWanted(tab, host, covered) {
  if (!tab?.artifact || !host || host.hidden || tab.marking || tab.navFailure) return false;
  if (tab.worktree !== activeWorktreePath || activeTabIn(tab.pane)?.id !== tab.id) return false;
  return covered || Boolean(tab.artifactSwap);
}

/* 판을 찍어 그 자리에 깐다. 같은 판의 같은 주소를 이미 깔았으면 다시 찍지 않는다. 깔렸으면 true. */
async function layArtifactShade(tab, host) {
  const shade = artifactShadeOf(host, true);
  if (!shade) return false;
  if (!shade.hidden && shade._label === tab.label && shade._url === tab.url) return true;
  let picture = null;
  try {
    picture = await invoke("browser_snapshot", { label: tab.label });
  } catch {
    picture = null;
  }
  if (typeof picture !== "string" || picture === "" || host._browserTab !== tab) return false;
  shade.src = picture;
  shade._label = tab.label;
  shade._url = tab.url;
  shade.hidden = false;
  return true;
}

function liftArtifactShade(host) {
  const shade = artifactShadeOf(host);
  if (!shade || shade.hidden) return;
  shade.hidden = true;
  shade.removeAttribute("src");
  shade._label = null;
  shade._url = null;
}

/* 판이 다시 선 뒤 한 프레임: 판이 제 그림을 올린 다음에 덮개가 떠난다. 그 사이 판이 또 누웠으면
 * 덮개는 남는다. */
function liftArtifactShadeAfterPane(tab, host) {
  const shade = artifactShadeOf(host);
  if (!shade || shade.hidden) return;
  requestAnimationFrame(() => {
    if (host._browserTab === tab && artifactShadeWanted(tab, host, browserTabCovered(tab))) return;
    liftArtifactShade(host);
  });
}

/* ---- 2단계 B(t-59665) ⑤·⑧: 여는 시계 ----------------------------------------------
 *
 * 아티팩트 페이지를 여는 때마다 판(label)에 시계 하나가 선다. 시계는 **보인 시간**만 센다 —
 * 판이 화면에 선 동안(`syncBrowserPanes`가 판을 세운 사각형이 있고 창이 숨지 않은 동안)만
 * 가고, 탭이 뒤로 가거나 창이 가려지면 멈춘다. 첫 그림은 페이지의 `finished`(열려던 주소의
 * 것)다. 그 뒤 한 박자(`--artifact-seen-thumb-ms`)를 더 본 페이지는 갤러리에 제 그림을 준다:
 * `artifact_thumbnail`에 판의 이름을 실어 청하면 스토어가 그 판을 찍어(창의 판 캡처 문,
 * 그 검사 그대로) 카드 크기로 줄여 같은 열쇠에 둔다 — 숨은 판은 아무도 안 본 페이지만 그린다.
 * 숫자는 토큰 표(`ui/tokens.css`)의 것이다. 시험은 토큰을 덮어 박자를 당긴다. */
const ARTIFACT_PAGE_TOKENS = Object.freeze({
  seenThumb: "--artifact-seen-thumb-ms",
  republishAutoMaxKb: "--artifact-republish-auto-max-kb",
  openSlow: "--artifact-open-slow-ms",
  openStalled: "--artifact-open-stalled-ms",
});
/* 열기의 두 결과 — 기록의 낱말이고 스토어(`record_open`)가 아는 둘이다. */
const ARTIFACT_OPEN_OUTCOMES = Object.freeze({ painted: "painted", stalled: "stalled" });
/* 토큰 하나를 읽는다 — 열 때마다 한 번이라 캐시하지 않는다(시험이 덮어쓴 값도 그대로 읽힌다). */
function artifactPageNumber(token, fallback) {
  const value = parseFloat(getComputedStyle(document.documentElement).getPropertyValue(token));
  return Number.isFinite(value) ? value : fallback;
}
/* 판(label) → 시계. 같은 판의 새 열기는 앞의 시계를 지운다 — 버린 열기는 잰 것이 아니다. */
const artifactOpenClocks = new Map();
/* id → 본 판에서 찍어 준 그림의 열쇠. 같은 열쇠를 두 번 찍지 않는다. */
const artifactSeenShots = new Map();

function artifactPaneShown(tab) {
  const said = browserSaid.get(tab.label);
  return said !== undefined && said !== "hidden" && !document.hidden;
}

function startArtifactOpenClock(tab, url, pressedAt = performance.now()) {
  stopArtifactOpenClock(tab.label);
  // 닫힌 탭의 시계는 떠난다 — 탭이 닫힐 때 문이 따로 없으니 새 시계가 설 때 쓸어 둔다.
  for (const [label, held] of artifactOpenClocks) {
    if (!tabs.includes(held.tab)) stopArtifactOpenClock(label);
  }
  const clock = {
    tab,
    url,
    // 누른 때부터 판이 서기까지도 사람이 기다린 시간이다 — 창이 보이는 동안만.
    visibleMs: document.hidden ? 0 : Math.max(0, performance.now() - pressedAt),
    shownSince: null,
    painted: false,
    paintedAtMs: 0,
    // 느림(⑧ 8 s)과 멈춤(30 s)의 눈금을 지났는가 — 머리띠의 한 줄이 읽는다.
    slow: false,
    stalled: false,
    markTimer: 0,
    seenTimer: 0,
  };
  artifactOpenClocks.set(tab.label, clock);
  artifactOpenTick(tab, artifactPaneShown(tab));
  // 빠른 페이지는 탭이 서기 전에 다 읽었다(`browserEarly`가 들고 있던 `finished`): 그 끝은 지금이다.
  if (!tab.loading && tab.url && sameFileUrl(tab.url, url)) artifactOpenPainted(clock);
  return clock;
}

function stopArtifactOpenClock(label) {
  const clock = artifactOpenClocks.get(label);
  if (!clock) return;
  disarmArtifactOpenTimers(clock);
  artifactOpenClocks.delete(label);
}

function artifactOpenVisibleMs(clock) {
  return clock.visibleMs + (clock.shownSince === null ? 0 : performance.now() - clock.shownSince);
}

/* 판이 보이거나 숨는 순간 — `syncBrowserPanes`가 판마다 부른다. */
function artifactOpenTick(tab, shown) {
  const clock = artifactOpenClocks.get(tab.label);
  if (!clock || clock.tab !== tab) return;
  const now = performance.now();
  if (shown && clock.shownSince === null) {
    clock.shownSince = now;
    armArtifactOpenTimers(clock);
  } else if (!shown && clock.shownSince !== null) {
    clock.visibleMs += now - clock.shownSince;
    clock.shownSince = null;
    disarmArtifactOpenTimers(clock);
  }
}

/* 보이는 동안만 가는 타이머. 첫 그림 전에는 다음 눈금 — 느림(`--artifact-open-slow-ms`), 그
 * 다음 멈춤(`--artifact-open-stalled-ms`) — 까지, 첫 그림 뒤에는 본 판의 그림을 찍는 한 박자까지.
 * 눈금은 보인 시간으로 재므로 판이 숨으면 멈추고 다시 서면 남은 만큼만 간다. */
function armArtifactOpenTimers(clock) {
  disarmArtifactOpenTimers(clock);
  const visible = artifactOpenVisibleMs(clock);
  if (!clock.painted) {
    const mark = !clock.slow
      ? { at: artifactPageNumber(ARTIFACT_PAGE_TOKENS.openSlow, 8000), reached: artifactOpenSlow }
      : !clock.stalled
        ? { at: artifactPageNumber(ARTIFACT_PAGE_TOKENS.openStalled, 30000), reached: artifactOpenStalled }
        : null;
    if (mark === null) return;
    clock.markTimer = setTimeout(() => {
      clock.markTimer = 0;
      if (artifactOpenClocks.get(clock.tab.label) !== clock || clock.shownSince === null || clock.painted) return;
      mark.reached(clock);
      armArtifactOpenTimers(clock);
    }, Math.max(0, mark.at - visible));
    return;
  }
  if (artifactSeenShots.get(clock.tab.artifact?.id) === artifactThumbnailKey(clock.tab.artifact?.row)) return;
  const wait = artifactPageNumber(ARTIFACT_PAGE_TOKENS.seenThumb, 500) - (visible - clock.paintedAtMs);
  clock.seenTimer = setTimeout(() => {
    clock.seenTimer = 0;
    if (artifactOpenClocks.get(clock.tab.label) !== clock || clock.shownSince === null) return;
    void snapArtifactSeen(clock);
  }, Math.max(0, wait));
}

function disarmArtifactOpenTimers(clock) {
  clearTimeout(clock.seenTimer);
  clearTimeout(clock.markTimer);
  clock.seenTimer = 0;
  clock.markTimer = 0;
}

/* 느림의 눈금: 머리띠가 「아직 읽는 중」이라 말한다. 기록은 아직이다 — 끝을 모른다. */
function artifactOpenSlow(clock) {
  clock.slow = true;
  paintArtifactOpenNote(clock.tab);
}

/* 멈춤의 눈금: 「멈춘 열기」로 기록에 남고, 머리띠가 그렇게 말하며 다시 읽기를 내민다. 덮개 뒤에서
 * 준비하던 새 판(⑦)이 안 오는 것이면 판은 더 숨어 있을 이유가 없다. */
function artifactOpenStalled(clock) {
  clock.stalled = true;
  recordArtifactOpen(clock, ARTIFACT_OPEN_OUTCOMES.stalled);
  dropArtifactSwap(clock.tab);
  paintArtifactOpenNote(clock.tab);
}

/* 첫 그림: 열려던 주소의 `finished`. 보인 시간이 기록에 한 줄로 남고, 늦다던 말은 내려간다. */
function artifactOpenPainted(clock) {
  if (clock.painted) return;
  clock.painted = true;
  clock.paintedAtMs = artifactOpenVisibleMs(clock);
  recordArtifactOpen(clock, ARTIFACT_OPEN_OUTCOMES.painted);
  const said = clock.slow || clock.stalled;
  clock.slow = false;
  clock.stalled = false;
  if (clock.shownSince !== null) armArtifactOpenTimers(clock);
  else disarmArtifactOpenTimers(clock);
  if (said) paintArtifactOpenNote(clock.tab);
}

/* 기록 한 줄(`artifact_open_record`): 어느 아티팩트의 어느 판을, 보인 시간 몇 ms에, 어떻게 — 첫 그림이
 * 왔는가(`painted`) 멈춘 열기의 눈금을 지났는가(`stalled`). 저장은 스토어의 책이다. 못 적어도 페이지는 선다. */
function recordArtifactOpen(clock, outcome) {
  const facts = clock.tab.artifact;
  if (!facts?.id) return;
  const record = {
    id: facts.id,
    version: facts.version ?? facts.current ?? null,
    visible_ms: Math.round(artifactOpenVisibleMs(clock)),
    outcome,
  };
  invoke("artifact_open_record", { record }).catch(() => {});
}

/* 머리띠의 한 줄을 다시 그린다 — 머리띠는 브라우저 판의 그림과 함께 선다. */
function paintArtifactOpenNote(tab) {
  if (stillShowing(tab)) paintBrowserView(tab);
}

/* 멈춘 열기의 「다시 읽기」: 판을 다시 읽히고 시계를 새로 세운다 — 새 열기다. */
function retryArtifactOpen(tab) {
  const clock = artifactOpenClocks.get(tab.label);
  const url = clock?.url ?? tab.url;
  tab.loading = true;
  invoke("browser_reload", { label: tab.label }).catch(() => {});
  startArtifactOpenClock(tab, url);
  if (stillShowing(tab)) paintBrowserView(tab);
}

/* 브라우저 판의 탐색 소식 가운데 아티팩트 페이지가 듣는 것(`listen("browser:nav")`): 여는 시계의
 * 첫 그림(⑤·⑧)과, 숨겨 준비하던 새 판의 끝(⑦). */
function noteArtifactPageNav(tab, said) {
  const swap = tab.artifactSwap ?? null;
  if (swap) {
    if (sameFileUrl(said.url, swap.url)) {
      if (said.state === "finished") void settleArtifactSwap(tab, swap);
      else if (said.state === "failed" || said.state === "dead") dropArtifactSwap(tab);
    } else {
      // 사람이 다른 곳으로 갔다(또는 늦은 소식): 판이 더 숨어 있을 이유가 없다.
      dropArtifactSwap(tab);
    }
  }
  const clock = artifactOpenClocks.get(tab.label);
  if (!clock || clock.tab !== tab) return;
  if (!sameFileUrl(said.url, clock.url)) return;
  if (said.state === "finished") artifactOpenPainted(clock);
  // 연결 실패는 잰 것이 아니다 — 실패 상자가 제 말을 한다.
  else if (said.state === "failed" || said.state === "dead") stopArtifactOpenClock(tab.label);
}

/* ---- 2단계 B(t-59665) ⑦: 새 판은 숨겨 준비한 뒤 바꾸고 읽던 자리를 지킨다 ----------------
 *
 * 다시 발행된 페이지는 전에는 그 자리에서 바로 새 주소로 갔다 — 읽던 페이지가 하얗게 비고 맨 위로
 * 돌아왔다. 이제 보고 있는 탭은: 보이던 그림을 깔고(④의 덮개), 스크롤을 묻고(`browser_eval`,
 * 판의 제 세계에서 `[scrollX, scrollY]`), 판을 눕힌 채(`tab.artifactSwap`) 새 판을 읽은 뒤, 그
 * 판이 다 뜨면 스크롤을 돌려놓고 판을 세운다 — 덮개는 한 프레임 뒤에 떠난다. 확대는 탭의
 * 것이라 그대로다. 보이지 않는 탭은 전처럼 바로 간다: 읽는 이가 없다.
 * 가벼운 발행물(HTML·Markdown)은 저절로, 무거운 것(PDF·토큰 표의 KB를 넘는 큰 페이지)은
 * 머리띠의 「최신으로」를 기다린다 — 큰 페이지를 읽던 사람 아래에서 몇 MB를 다시 읽지 않는다. */
function artifactRepublishIsHeavy(row) {
  if (extensionOf(row?.path ?? "") === "pdf") return true;
  const cap = artifactPageNumber(ARTIFACT_PAGE_TOKENS.republishAutoMaxKb, 1024) * 1024;
  return (Number(row?.bytes) || 0) > cap;
}

async function swapArtifactTab(tab, facts, path) {
  const url = pathAsFileUrl(path);
  const host = groupOf(tab.pane)?.browserView ?? null;
  const reading = host && !host.hidden && host._browserTab === tab && tab.worktree === activeWorktreePath
    && activeTabIn(tab.pane)?.id === tab.id && artifactPaneShown(tab);
  if (!reading) {
    submitBrowserAddress(tab, url);
    startArtifactOpenClock(tab, url);
    return;
  }
  await layArtifactShade(tab, host);
  let scroll = null;
  try {
    scroll = await invoke("browser_eval", { label: tab.label, expression: "[scrollX, scrollY]" });
  } catch {
    scroll = null;
  }
  // 묻는 사이 또 바뀌었거나 탭이 떠났으면 이 바꾸기는 지난 것이다.
  if (tab.artifact !== facts || !tabs.includes(tab)) return;
  const at = Array.isArray(scroll) && scroll.length === 2 && scroll.every((n) => Number.isFinite(n))
    ? scroll.map((n) => Math.round(n))
    : null;
  tab.artifactSwap = { url, scroll: at };
  // 판이 덮개 뒤에 눕는다 — 덮개는 이미 깔렸으니 찍지 않는다.
  syncBrowserPanes();
  submitBrowserAddress(tab, url);
  startArtifactOpenClock(tab, url);
}

/* 새 판이 떴다: 읽던 자리로 돌려놓은 다음 판을 세운다. 자리를 못 돌려도 새 판은 선다. */
async function settleArtifactSwap(tab, swap) {
  const [x, y] = swap.scroll ?? [0, 0];
  if (x !== 0 || y !== 0) {
    try {
      await invoke("browser_eval", { label: tab.label, expression: `scrollTo(${x}, ${y})` });
    } catch {
      // 판의 세계가 답하지 않았다 — 맨 위라도 새 판이다.
    }
  }
  if (tab.artifactSwap !== swap) return;
  tab.artifactSwap = null;
  syncBrowserPanes();
}

function dropArtifactSwap(tab) {
  if (!tab.artifactSwap) return;
  tab.artifactSwap = null;
  syncBrowserPanes();
}

/* 머리띠의 셋째 줄(⑦·⑧): 기다리는 새 판 — 「새 버전 N이 발행되었습니다 · 최신으로」. 없으면 접힌다. */
function paintArtifactStripNote(strip, tab) {
  const note = strip.querySelector(".artifact-strip-note");
  if (!note) return;
  const facts = tab?.artifact ?? null;
  const words = note.querySelector(".artifact-strip-note-words");
  const act = note.querySelector(".artifact-strip-note-act");
  let pending = facts?.pending ?? null;
  // 사람이 고르개로 그 번호를 골랐거나 그 사이 더 새 판이 섰으면 기다릴 것이 없다.
  if (pending && (pending.version === facts.version || (pending.version ?? 0) <= (facts.current ?? 0))) {
    facts.pending = null;
    pending = null;
  }
  if (pending) {
    words.textContent = t("artifacts.strip.newVersion", "새 버전 {{n}}이 발행되었습니다", { n: pending.version });
    act.textContent = t("artifacts.strip.latest", "최신으로");
    act.hidden = false;
    act.onclick = () => {
      facts.pending = null;
      refreshArtifactTab(tab, pending, { force: true });
    };
    note.dataset.kind = "pending";
    note.hidden = false;
    return;
  }
  // 늦은 열기(⑧): 느림의 눈금을 지나면 「아직 읽는 중」, 멈춤의 눈금을 지나면 「멈춘 열기」와 다시 읽기.
  const clock = tab?.kind === "browser" ? artifactOpenClocks.get(tab.label) ?? null : null;
  if (clock && clock.tab === tab && !clock.painted && (clock.slow || clock.stalled)) {
    if (clock.stalled) {
      words.textContent = t("artifacts.open.stalled", "멈춘 열기 — 페이지가 {{seconds}}초 동안 뜨지 않았습니다", {
        seconds: Math.round(artifactPageNumber(ARTIFACT_PAGE_TOKENS.openStalled, 30000) / 1000),
      });
      act.textContent = t("artifacts.open.retry", "다시 읽기");
      act.hidden = false;
      act.onclick = () => retryArtifactOpen(tab);
      note.dataset.kind = "stalled";
    } else {
      words.textContent = t("artifacts.open.slow", "아직 읽는 중입니다…");
      act.hidden = true;
      note.dataset.kind = "slow";
    }
    note.hidden = false;
    return;
  }
  note.hidden = true;
  act.hidden = true;
  delete note.dataset.kind;
}


/* 본 판의 그림을 갤러리 썸네일로: 현재 파일(최신 번호)을 보는 페이지 판만, 열쇠마다 한 번. 답이
 * 그림이면 카드의 캐시에 들고, 서 있는 카드와 서랍에 바로 입힌다. */
async function snapArtifactSeen(clock) {
  const tab = clock.tab;
  const facts = tab.artifact;
  const row = facts?.row ?? artifactRows.get(facts?.id ?? "") ?? null;
  if (!row || row.kind !== "page" || !ARTIFACT_THUMB_KINDS.has(row.kind)) return;
  const seat = artifactFeedbackSeat(tab);
  if (seat === null || (seat.shown !== null && seat.shown.n !== (facts.current ?? null))) return;
  const key = artifactThumbnailKey(row);
  if (artifactSeenShots.get(row.id) === key) return;
  // The tab's facts may name an older file than the list does (a heavy republish
  // keeps the old row until the pane reloads): a shot under that key would only be
  // dropped after the await, so none is taken (v1.1.129 A5).
  if (key !== artifactThumbnailKey(artifactRows.get(row.id) ?? row)) return;
  artifactSeenShots.set(row.id, key);
  let answer = null;
  try {
    answer = await invoke("artifact_thumbnail", { id: row.id, label: tab.label });
  } catch {
    answer = null;
  }
  // 찍는 동안 목록이 이 행을 새 파일로 바꿨다 — 옛 그림을 새 열쇠의 캐시에 넣지 않는다(대기열 쪽과 같은 비교).
  if (key !== artifactThumbnailKey(artifactRows.get(row.id) ?? row)) {
    if (artifactSeenShots.get(row.id) === key) artifactSeenShots.delete(row.id);
    refillArtifactThumbQueue();
    return;
  }
  if (typeof answer?.data_url !== "string" || answer.data_url === "") {
    artifactSeenShots.delete(row.id);
    // 찍는 동안 갤러리가 이 카드를 건너뛰었다 — 이제 숨은 판에 청할 차례를 준다.
    refillArtifactThumbQueue();
    return;
  }
  artifactThumbFailed.delete(row.id);
  rememberArtifactThumb(row.id, answer.data_url);
  repaintArtifactCardThumb(row.id);
  const view = artifactsView();
  if (view && artifactSelectedId === row.id) void paintArtifactPreview(view, artifactRows.get(row.id) ?? row);
}

/* 머리띠가 든 만든 판 — 주석의 받을 곳이 기본으로 고른다. 없으면 null. */
function artifactFactsMaker(facts) {
  if (!facts?.maker) return null;
  return artifactMakerTerm({ origin: { pane: facts.maker }, modified_ms: facts.madeAt });
}

listen("artifacts:published", (event) => noteArtifactPublished(event?.payload ?? null));
// 지난번 창이 남긴 「새 N」 — 탭의 알약은 탭 줄이 처음 그릴 때 선다.
paintArtifactUnseenNav();

/* 카탈로그가 움직였다는 백엔드의 말: 판이 서 있으면 다시 읽고, 칩의 수는 늘 다시
 * 센다. 폴러가 아니다 — 이 이벤트가 곧 폴이다. */
listen("artifacts:changed", () => {
  artifactVersionsGeneration += 1;
  for (const strip of document.querySelectorAll(".artifact-strip")) {
    if (strip._facts && !strip.hidden) paintArtifactStrip(strip, strip._tab, strip._onVersion);
  }
  artifactAskedAt = 0;
  const tab = artifactsTab();
  if (tab && stillShowing(tab)) void refreshArtifacts();
  void refreshArtifactCounts();
});
