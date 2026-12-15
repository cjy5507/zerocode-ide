# zo — ZeroCode의 에이전트 CLI

`zo`는 ZeroCode 저장소 안의 독립 Cargo 워크스페이스(`zo-ide/`)에서 나오는 코딩 에이전트 CLI다. 창 없이도 완결된 CLI이고,
창 안에서는 PATH에서 감지되는 통합이다. 제품 사양 전체는 [`../docs/PRODUCT.md`](../docs/PRODUCT.md) §2.2·§3.4.

## 무엇을 하는가
- **프로바이더**: Anthropic(OAuth·API 키), OpenAI ChatGPT 백엔드(Codex 계정 — WebSocket·SSE, `previous_response_id` 이어 보내기),
  Google(Gemini Code Assist·Antigravity 레지스트리), OpenAI 호환 게이트웨이.
- **계정**: 창이 고른 계정을 `CLAUDE_CONFIG_DIR`/`CODEX_HOME`으로 받고, 전환은 채널 `auth.reload`로 값이 온다. `~/.codex`를 몰래 쓰지 않는다.
- **모델 카탈로그**: shipped 표 + 발견 계층(codex 캐시·Anthropic `/v1/models`·Google·Antigravity) → 가족 별칭(`fable`·`opus`·`sol`·`gemini-flash`…).
  모델의 사실(effort 목록·fast 티어·capabilities·가족·이름)은 카탈로그 행의 필드이고 코드는 id 문법과 프로바이더 기본값만 안다 — 새 세대
  (GPT-6 astra)는 발견되는 날 `openai-latest`를 넘겨받고 `astra`·`gpt-6` 별칭을 얻는다. `zo models [--refresh]`, 정책 `modelUpdatePolicy auto|notify|pinned`, TTL 6 h.
- **TUI**: codex 식 접기·리사이즈 재접기·인라인 팝업, Working 줄이 현재 도구·대상·경과와 헬퍼 파도, 15 s 뒤 모델 대기, 60 s 뒤 정적을 말한다.
- **서브에이전트**: `Agent`·`SpawnMultiAgent`·`Workflow`·`Task`. 인라인 헬퍼 또는 팀메이트 판(`--teammate <dir>`, 창이 판을 연다).
- **난이도 오케스트레이션**: 스마트 라우터가 매 턴을 판정하고, `Large`면 호스트가 먼저 최대 4갈래 읽기 전용 사전 분석을 병렬로 돌려 결과를 문맥에 앉힌 뒤 모델이 그 위에서 종합한다(`smart.orchestration auto|model|off`, 배너로 무엇을 하는지 먼저 말한다). Medium 이하는 모델이 이끈다 — `docs/design/zo-orchestration-by-difficulty.md`.
- **판단 Shadow**(기본 꺼짐): `smart.decisionShadow: "shadow"`이면 라우팅 probe가 읽는 과업마다 같은 규칙표의 typed 판단을 TypeSafe System One(`jev-latest`, 키 `TYPESAFE_API_KEY`)에 묻고
  probe 옆에 적는다 — **과업 글의 앞 2,000자가 `api.typesafe.ai`로 간다.** 라우팅은 바뀌지 않고, 턴은 기다리지 않는다. 원장은 지문만 든 `smart-router/decision-shadow.jsonl`,
  읽는 곳은 `zo --doctor`의 Jev 행과 `zo decision-shadow eval --labels <file.jsonl>` — `../docs/design/jev-decision-shadow-20260917.md`.
- **걸음 effort 조절기**: 한 턴 안의 요청마다 추론 노력을 표 하나가 정한다 — 직전 도구 배치가 읽기뿐이면 한 단 아래, 같은 호출 반복·도구 오류 연속·검사 빨강이면 한두 단 위,
  사람의 `--effort` 상한 안에서. 낱말이 없으면 표만 돌고 `smart-router/step-effort-zo.jsonl`에 적으며 아무것도 적용하지 않는다; `smart.stepEffort: "on"`이 적용, `"shadow"`/`"auto"`는
  엇갈린 걸음과 다섯 걸음마다 Jev에 한 번 묻는다(자리 `step_effort`) — `../docs/design/zo-step-effort-governor-20260921.md`.
- **관련성 컴팩션**(기본 꺼짐): `smart.jevCompaction: "shadow"|"on"|"auto"`이면 문맥이 차서 요약할 때 보존 꼬리 밖 도구 결과 블록마다 「남은 목표에 아직 필요한가」를 Jev에 병렬로 묻고(벽 하나 3 s, 못 온 답=keep),
  `on`·오른 `auto`는 `drop`(P≥0.7)을 요약 입력에서 뺀다 — 원문은 microcompact와 같은 볼트 봉인·복원 기계로 잃지 않는다. 원장 `smart-router/compaction-relevance.jsonl`, 라벨은 사후(다섯 턴 안 되읽기=후회, 자리 `compaction`); 재생 하네스 `tools/compaction-replay`.
- **의도 재순위**(기본 꺼짐): `smart.jevMentionRerank: "shadow"|"on"|"auto"`이면 작성창 `@` 팝업의 퍼지 첫 페이지(여덟 행)와 `/resume` 목록 첫 페이지를 두고 「쓰고 있는 문장이 어느 행을 뜻하는가」를 Jev에 비동기로 한 번 묻는다(자리 `mention_rerank`, 벽 1.5 s, 최신 물음 하나만). 퍼지 순서가 먼저 뜨고, `on`·오른 `auto`는 고르기가 아직 첫 행일 때만 답의 순서를 얹는다; 못 온 답·늦은 답·움직인 고르기=퍼지 그대로. 보내는 것은 문장 앞 1,000자·친 글자·행 이름 여덟·행이 보여 주는 머리 320 B(파일 본문 없음). 원장 `smart-router/mention-rerank.jsonl`, 라벨은 비교(고른 행==Jev 1위, 완성마다); 재생 하네스 `tools/mention-rerank-replay`.
- **자율 실행**: `/goal`, `/loop`, 헤드리스 `--loop-every/--loop-until/--loop-max`. 한도는 `autonomy/limits.rs` 표 하나, 429는 자동 재개.
- **고정 하네스**: 시스템 핵심·도구 스키마·스킬 색인·리마인더를 계열별 예산 게이트로 관리(`--prompt-input`). 드리머 리마인더는 wire 채널.
- **회상**: 본문 색인 + 세컨드 브레인 그래프 관계. 완료 영수증, 도구 습관 넛지, 긴 결과 다이제스트.
- **창 연동**: 훅 리포터(`POST /hook/zo`, claude 철자 이벤트)와 이벤트 채널(loopback JSON-RPC; `session.*`, `permission.respond`, `auth.reload`,
  `session_status`/`turn`/`subagents` 프레임). 계약은 [`docs/events-channel.md`](docs/events-channel.md), JSON 출력은 [`docs/json-contract.md`](docs/json-contract.md).

## 사용

`smart.plan.apply: true`는 비용 기반 턴 선택을 명시적으로 켠다(기본 `false`). 같은 프로젝트·역할·난이도·위험도와 정확한 모델·effort·실행 형태·검증 방식으로 비교하며, 최근 28일 안의 독립 과업 영수증이 현재 경로와 대안 각각 12개 이상 있어야 한다. 객관 검사 통과율은 최소 90%, 전체 관측 비용 절감은 최소 10%를 요구한다. 모델 변경의 문맥 재전송 비용도 더하며, 명시한 모델·effort는 변경하지 않는다.

현재 적용 가능한 형태는 `smart.policy: "classic"`에서 객관 검사 명령이 있는 단독 턴이다. Architect의 역할 분리 계약이나 명시적인 걸음 조절 정책을 덮어쓰지 않고 보류한다. 기록은 `smart-router/plan-receipts.jsonl`에 남으며, 부족한 표본·실패한 검사·손상된 기록·클라이언트 준비 실패는 기존 실행으로 돌아간다. 하위 작업 비용 미정산, 압축, 모델/effort 변경, 누락된 사용량, 혼합 캐시 TTL 등은 미상으로 남겨 자동 선택 근거에서 제외한다. 달러는 공개 단가로 계산한 API 환산값이며 구독 요금 청구액이 아니다. 적용 시 턴에 선택한 모델이 표시된다.

```bash
zo                                   # 대화형 TUI (이벤트 채널 :0 자동)
zo --model astra --effort xhigh      # 별칭 또는 릴리즈 id (gpt-6-astra)
zo --resume                          # 최근 세션 목록 / --continue = 최신
printf 'prompt' | zo -p              # append-only 출력
printf 'prompt' | zo --json --last-message answer.md
zo --permission-mode read-only --status
zo models --refresh
zo decision-shadow eval --labels labels.jsonl   # probe·typed 판단을 사람의 라벨로 채점
```
`zo commands --json`은 현재 폴더에서 호출할 수 있는 내장·사용자·활성 플러그인 명령과 출처를 보여 준다. 발견 중에는 명령이나 훅을 실행하지 않는다. 내장 명령이 같은 이름의 사용자·플러그인 명령보다 우선한다.

기본 TUI에서 `/model`을 열고 모델명·별칭·공급자를 입력하면 연결된 후보만 좁혀진다. ↑↓로 모델, ←→로 추론 강도를 고르고 Enter로 적용한다. Ctrl+S는 이번 대화와 새 대화 기본값 사이의 저장 범위를 바꾼다. Tab으로 보조 모델을 지정하면 실제 위임 때만 사용한다. 자동 위임을 고르면 기존 라우터가 선택한다. Esc는 적용 전 변경을 취소한다. `/harness`는 주·보조 모델, 권한, 실제 도구 수, 고정 입력의 로컬 추정치와 모델 프로파일의 출처를 보여준다. `/result`는 최근 도구 실행의 원문을 열고, 같은 턴에 실패가 있으면 그 근거를 먼저 보여준다.

내장 슬래시: `/model /harness /result /fast /thinking /theme /permissions /new /resume /fork /rename /export /compact /rewind /goal /loop /status /context /warnings /help /exit /clear`.
추론 강도는 `/model`에서 고른다.
설정 `helperModel`(`{"model": "<모델 id>", "effort": "low"}`)을 두면 위임한 일(`Agent` · `SpawnMultiAgent` · `Workflow`)이 그 모델로 돈다. 호출이 직접 정한 모델 · `agent`, `fork`, `model:`을 적은 사용자 에이전트, 이번 턴에 사람이 이름 부른 모델은 그대로 둔다. 비워 두면 지금처럼 라우터가 고른다.
색 테마는 `/theme`이나 설정 `theme`으로 고른다. 기본 `terminal`은 터미널(창)의 테마를 따르고, 이름 있는 테마는 고정이라 터미널의 테마를 바꿔도 그대로다(`/theme`이 `pinned`로 알려 준다). 창 밖 터미널에서는 바탕과 대비가 모자란 색만 zo를 시작할 때의 팔레트로 올려 그리므로, 그 색은 zo를 다시 시작해야 새 테마를 따른다. 문장 속 코드는 그 테마가 정한 색, 정한 것이 없으면 그 테마의 파랑으로 그린다. 창 안의 `terminal`은 제목 · ✻ · 푸터의 모델 이름 · 폴더를 창의 글자색으로, 경고 수를 `⚠`와 같은 노랑으로 그린다 — 푸터 첫 줄에서 색이 있는 것은 모드 표시(`Full Access` · `Plan mode` · goal · loop)뿐이다. zo가 바탕색을 알 수 없는 터미널(Windows Terminal 등)에서는 설정 `terminalBackground`(`auto` · `light` · `dark`, 한 번만 덮는 `ZO_TERMINAL_BACKGROUND`)로 바탕이 밝은지 어두운지 알려 준다. 16색 터미널(옛 Windows 콘솔 창 등)에서는 바뀌는 것이 없다. 터미널이 답하지 않고 이 설정도 없으면 zo는 `COLORFGBG`로 어림하는데, 그 값이 실제 바탕과 다르게 남아 있으면(tmux · ssh 너머 등) 이 설정으로 정한다.

```sh
zo --plain 'Explain this repository'            # 한 번 실행하고 종료
zo --plain --prompt-file task.txt              # UTF-8 파일, - 는 stdin 전체
zo --output-schema result.schema.json --last-message result.json 'Return the result'
zo --plain --max-turns 6 --max-output-tokens 4096 'Inspect the code'
zo --add-dir ../library --worktree ../review-tree 'Inspect this checkout'
zo session list --query 'migration' --offset 0 --limit 100 --json
zo session fork latest --name experiment
zo session rename latest 'Investigation'
zo session export latest conversation.jsonl     # 새 파일에만 저장
zo review --uncommitted                        # read-only 검사
zo review --base main
zo review --commit HEAD
zo plugin list --json
zo plugin get example
zo plugin install ./example-plugin
zo plugin enable example
zo plugin disable example
zo plugin validate ./example-plugin
zo plugin update example
zo plugin uninstall example
zo hooks list --json                           # 설정과 플러그인의 병합된 훅
zo mcp diagnose --json                         # 설정 진단, 연결 시험은 하지 않음
```

`--settings <파일>`은 사람의 설정 문서 하나를 더 읽는다(Claude Code의 같은 플래그). 다른 모든 설정 뒤에 합쳐지므로 같은 키에서는 이 파일이 이기고, 사람의 문서로 읽힌다 — `enableAllProject…` 허락을 여기서 줄 수 있고, 저장소의 설정은 이 파일보다 넓히지 못한다. 없는 파일이면 세션을 열지 않는다. 이 프로세스 안의 모든 설정 읽기에 들고, 따로 뜨는 도우미 판에는 넘어가지 않는다.

파일 경로는 `--cwd` 폴더를 기준으로 읽고, worktree로 이동하기 전에 정규화한다. 위치 인자·프롬프트 파일·stdin은 하나만 고른다. 파일이나 위치 인자를 주지 않은 파이프는 기존 줄·붙여넣기 동작을 유지한다. 대화형 터미널의 위치 인자는 첫 질문으로 실행한 뒤 TUI를 유지한다.

출력 스키마는 세션을 열기 전에 검사한다. 외부 파일·네트워크 참조는 가져오지 않는다. 최종 답이 JSON 또는 스키마와 맞지 않으면 실패로 종료하고 `--last-message` 파일을 쓰지 않는다. JSONL 이벤트는 진행 기록이며 검증된 최종 JSON 파일과 구분한다.

`--max-turns`는 이번 실행의 전경 모델·도구 반복 횟수를 센다. `--max-output-tokens`는 전경 런타임이 보고한 출력 토큰을 턴 사이에 누적한다. 하위 에이전트와 압축은 별도 사용량 계산을 쓴다. 이 옵션은 요청 사이와 최종 답에서 검사하는 중단 장치이며 달러 지출 상한이 아니다. 한 응답이 상한을 넘으면 답을 잘라 성공으로 보이지 않고 실패한다. 달러 상한은 하위 작업·압축·재시도·모델 변경을 함께 정산하는 계정이 필요해서 아직 제공하지 않는다.

`--add-dir`는 이번 실행에 정규화한 폴더만 추가한다. 권한 모드와 deny 규칙은 계속 적용된다. `/resume`은 모든 적격 세션에서 비동기로 검색하며 PageUp·PageDown으로 결과 페이지를 바꾼다. `/fork [이름]`은 원본 대화를 보존하고 독립된 대화로 이동한다. 파이프의 `/fork`는 복제 경로를 출력한다. `/rename <이름>`과 `/export <새 파일>`도 사용할 수 있다.

훅 명령의 환경 변수 `HOOK_TOOL_INPUT` · `HOOK_TOOL_OUTPUT`은 64 KiB에서 잘린다. 잘리면 `HOOK_TOOL_INPUT_TRUNCATED` · `HOOK_TOOL_OUTPUT_TRUNCATED`에 원래 바이트 수가 들어간다. 전체 입력과 출력은 늘 stdin의 JSON(`tool_input` · `tool_input_json` · `tool_output`)으로 간다.

권한 모드 `read-only | workspace-write | danger-full-access`(Claude Code 별칭 수용), effort `off…max|ultra|smart`.

## 자동화 그래프

`Workflow`의 `mode: "graph"`는 `agent`·`check`·`branch`·`dream`·`end` 노드를 실행한다.
[검증·수리 예제](examples/workflows/verified-repair-graph.json)를 `WorkflowValidate`로 확인한 뒤
`Workflow`에 `{"spec": <예제>, "input": "작업 내용", "runId": "repair-1"}` 형태로 전달한다.
검증 명령은 해당 프로젝트의 명령으로 바꾸고, 실제 변경을 검증하는 조건을 사용한다.

- `agent`는 기존 `phases`의 에이전트를 실행한다. 단일 실행의 `{item}`에는 직전 노드 결과가 들어온다.
- `check`는 실제 명령 종료 코드로 성공·실패 경로를 고른다. `branch`는 지정한 노드 결과의 JSON pointer 값을 비교한다.
- 순환 경로는 `graph.max_steps`로 제한한다. 에이전트 수·출력 토큰·비용 예산도 재개 시 이어진다.
- `dream`은 마지막 작업 이후 통과한 검증 명령을 기존 Dreamer에 기록한다. 서로 다른 세션에서 반복·검증된 교훈만 기억으로 승격한다. 모델 재학습이나 자동 스킬 활성화는 하지 않는다.

같은 `runId`로 다시 호출하면 완료한 노드를 재실행하지 않는다. `resumeFromRunId`도 같은 경로이며,
그래프 재개는 원래 명세와 입력이 같아야 한다. 새 작업이나 다음 예약 실행에는 새 `runId`를 사용한다.
실행 중 프로세스가 죽어 결과가 불확실하면 `blocked`로 멈춘다. 외부 효과를 확인하기 전에는 새 실행을 만들지 않는다.
재개 후 dreaming에는 새 검증이 필요하며, 완료 기록 재생의 검증 표시는 과거 실행을 뜻한다.
창의 원장 워커를 쓰는 그래프는 전용 작업 워크트리에서 실행하고, 참조하는 phase에 `worktree: false`를 명시한다.
별도 원장 워커 워크트리의 자동 병합은 지원하지 않으므로 해당 조합은 실행 전에 거부한다.
네이티브 격리 실행은 `isolation: "worktree"`와 `apply: "sequential"`을 함께 써야 한다.

체크포인트는 기존 workflow 저장소의 `<runId>.graph.json`에 남고, `WorkflowRuns`로 단계 기록을 확인한다.

## 자동 시작과 예약

zo 세션이 켜져 있으면 기본 60초 유휴 뒤 실행 기록을 확인하고 dreaming을 시작한다.
실행 기록이 없으면 curation을 건너뛴다. 유휴 curation의 성공 간격은 6시간이며, 여러 세션과 압축·종료 훅은 같은 잠금과 성공 기록을 공유한다.
`autoDreamEnabled: false` 또는 `ZO_DREAM=0`으로 자동 dreaming을 끈다.
유휴 지연은 `autonomy.idleDreamDelaySecs` 또는 `ZO_AUTONOMY_IDLE_DREAM_DELAY_SECS`로 설정한다.

자동 dreaming은 모델에 아무것도 묻지 않는다. 사람의 말을 빠른 모델에 보내 교훈을 묻던 기능(`dreamLessons`, `zo dream-lessons`)은 v1.1.149에서 걷어냈다 — 설정 파일에 `dreamLessons`가 남아 있어도 읽지 않고, 오류도 내지 않는다.

그래프를 반복하려면 `WorkflowLibrary`에 저장한 뒤 `CronCreate`에 한 번 등록한다.
예를 들어 저장된 `repair-check` 그래프를 30분마다 실행하는 등록 입력은 다음과 같다.

```json
{
  "schedule": "*/30 * * * *",
  "workflow": {"library": "repair-check", "input": "실패한 회귀 검사 수리"},
  "description": "회귀 검사와 수리"
}
```

`workflow`에는 `{"spec": <그래프 JSON>, "input": ...}`도 쓸 수 있다. 등록 시 라이브러리의 명세를 복사하므로 이후 라이브러리 수정이 예약을 바꾸지 않는다.
에이전트가 있는 예약에는 `budget.max_agents`와 `budget.max_output_tokens`가 필요하다.
현재 세션의 권한·도구 제한과 남은 예산을 적용하며, 부모 모델의 호출 없이 엔진이 직접 시작한다.
사용량 영수증이 없는 원장 워커는 예약 그래프에서 거부한다. 네이티브 워커 또는 검사만 있는 그래프를 사용한다.

주기마다 실행 ID를 새로 만들되, 같은 예약의 이전 실행이 끝나기 전에는 다른 세션도 다음 실행을 시작하지 않는다.
결과나 사용량이 불확실하면 공유 예약을 중지한다. `CronList`의 `workflow_active_at`과 `workflow_blocked_reason`으로 확인한다.
외부 효과를 확인한 뒤 `CronDelete`로 기존 예약을 지우고 다시 등록한다. 사용량 불확실성으로 멈춘 세션은 새 세션에서 다시 시작한다.
`CronRunDue`는 그래프를 프롬프트 작업으로 바꾸지 않으며, `CronList`·`CronDelete`는 기존 예약 관리 도구를 그대로 쓴다.
이 자동 실행은 켜져 있는 zo 세션의 유휴 엔진을 사용한다. 앱을 닫은 뒤 실행하는 OS 서비스는 설치하지 않는다.

## 구조
```
zo-ide/
├── crates/
│   ├── core-types/ telemetry/ plugins/ decision-core/ codegraph/   # 잎
│   ├── api/            프로바이더·OAuth·클라이언트·모델 문맥 창
│   ├── runtime/        대화 런타임·설정·훅·권한·모델 발견(model_discovery)·스트리밍
│   ├── tools/          도구 레지스트리(spawn 패밀리·워크트리·워크플로 엔진·에이전트 명부)
│   ├── commands/       슬래시 카탈로그
│   ├── mock-anthropic-service/   시험용 목 서버
│   └── zo-ide/         ★ 바이너리 `zo`: session/(plain_session·subagent_progress·completion pump)
│                       tui/(app·view·painter·activity·strings) ide/(args·events·reporter·channel) autonomy/(limits·scheduler·runner·loops)
└── docs/               events-channel · json-contract · model-catalog-discovery · code-rules · testing · analysis/ briefs/ bench/
```

## 데이터
`~/.zo/settings.json`(model 가족 별칭·reasoningEffort·providers·mcpServers·workspaceTrust·autonomy 오버레이),
`~/.zo/model-catalog.json`(모델 카탈로그 오버레이 — settings 의 `modelCatalog` 키는 파일이 없을 때만 읽는 레거시),
`~/.zo/projects/<slug>/sessions/*.jsonl`(턴마다 영속), `~/.zo/projects/<slug>/state/agents/`(헬퍼 명부 — 세션 소유 registry + 채택 미러, t-2511 착지),
`~/.zo/cache/`(모델 카탈로그·프롬프트 캐시 원장), `~/.zo/logs/zo-ide.log`.

zo가 값싼 모델에 맡기는 일 가운데 둘은 세션이 쓰는 공급자 안에 머문다: 한도를 넘긴 도구 출력 접기(`toolDigest`, 기본 켜짐), 병렬 과업 나누기.
접기는 그 공급자에 제 빠른 모델이 있을 때만 그 모델에 묻는다.
사용자 지정 공급자(`providers`, 내장 DeepSeek 포함)는 `fast_model`을 적지 않으면 제 빠른 모델이 없고, 로컬 모델과 카탈로그가 모르는 이름의 세션에도 없다. 그런 세션은 접지 않고 넘친 출력의 앞뒤를 자른다.
사용자 지정 공급자에는 제 빠른 모델을 적어 줄 수 있다: 그 공급자의 `providers` 줄에 `"fast_model": "<id>"`를 적으면, 그 공급자가 서비스하는 세션의 접기 · 나누기 · 난이도 판정이 그 모델에 묻는다(예: `{"name": "myhost", "base_url": "…", "models": ["big", "small"], "fast_model": "small"}`). `<id>`는 그 줄의 `models`에 있는 것이어야 하고, 없으면 적지 않은 것과 같다. 요청은 그 공급자의 끝점으로만 가고, 모델은 `<공급자 이름>/<id>`로 가리킨다(끝점에는 `<id>`만 보낸다). 그 이름이 그 공급자로 되돌아오지 않으면 묻지 않는다: 같은 이름의 공급자가 앞에 또 있고 그쪽도 그 id를 서비스하는 경우, 공급자 이름이 비었거나 `/` · `://`가 든 경우가 그렇다. `fast_model`의 값이 글자가 아니면(숫자 · 참거짓 · 목록) 그 키만 버리고 한 줄로 알린다. 적으면 그 모델로 가는 요청이 는다 — 접기는 한도를 넘긴 도구 출력 전체(최대 240,000자)와 그 도구 입력의 앞 400자를, 난이도 판정은 턴의 말과 도우미의 과업 글을 싣는다. 전에는 이런 세션에서 둘 다 나가지 않았다. 적지 않으면 전과 같다. 내장 DeepSeek에는 zo가 대신 적어 두지 않았다.
과업 나누기는 제 빠른 모델이 없는 세션(`fast_model`을 적지 않은 사용자 지정 공급자 포함)에서 세션의 제 모델로 묻는다. 나누기도 접기 · 난이도 판정처럼 세션이 그 공급자에서 쓰는 로그인으로 묻는다.
접기는 `"toolDigest": "off"` 또는 `ZO_TOOL_DIGEST=off`로 끈다.
스마트 라우터의 난이도 판정(`smart.autoClassifier`, 기본 `probed`)도 같은 규칙을 따른다. 턴의 말과 도우미의 과업 글은 세션이 쓰는 공급자의 빠른 모델에만 묻는다. 판정을 부르는 설정값은 `probed` 하나다: `deterministic` · `assisted`에서는 턴에도 도우미에도 빠른 모델 판정을 묻지 않는다(Jev 판단을 켠 세션이 비교용으로 뽑는 대조 표본도 묻지 않고, Jev 판단 자체는 그 스위치대로 묻는다). `off`는 판정도 Jev 판단도 묻지 않는다 — 도우미의 모델 고르기까지 끄려면 `smart.enabled: false`. 세션의 공급자는 모델 카탈로그가 먼저 말한다: 모델을 `<공급자 키>/<id>`로 적었으면 id가 어떻게 읽히든 그 키의 공급자이고(`openai/gemini-…` 세션은 OpenAI의 빠른 모델에 묻는다), 카탈로그에 손으로 적은 줄은 적힌 공급자의 것이다. 접기 · 나누기도 같은 읽기를 쓴다. 제 빠른 모델이 없는 세션은 묻지 않고 낱말 판정표만 쓴다(Jev 판단을 켠 세션은 그 답이 대신 정한다).

스마트 라우팅(`smart.enabled`, 기본 켜짐)이 뜻해서 연결된 다른 공급자를 쓰는 길은 그대로 있다. 아래는 그 길과 각 길에 닿는 키다(키 이름과 기본값은 코드에서 확인했고, 바꾼 뒤의 동작은 재지 않았다).
- 검증 다리가 다른 공급자의 모델로 교차 확인한다: `smart.verifyCrossProvider`(기본 `true`)를 끄면 주 모델의 공급자에서 고른다.
- 구현이 아닌 도우미(탐색 · 분석 · 조사 · 검토 · 검증)의 모델은 라우터가 점수로 고르며, 다른 공급자의 모델일 수 있다. 검토 · 검증 역할에는 `smart.allowCrossProviderDiversity`(기본 `true`)가 다른 공급자 모델에 가산점을 더한다 — 끄면 그 가산점만 없어지고, 다른 공급자 모델이 후보에서 빠지지는 않는다. 자동으로 고르는 도우미를 한 공급자 안에 두려면 `smart.providerAllowlist`에 그 공급자만 적는다(예: `["anthropic"]`; `openai` · `google`). 이 목록은 자동 고르기만 거르고, 사람이 제 문서에 지정한 모델은 목록 밖이어도 쓰인다(저장소가 지정한 모델은 목록 안에서만 쓰인다 — 아래). 구현 도우미는 부모의 공급자에 묶인다. 기본 정책(Architect)이 검증 다리와 계획 단계를 고르는 연결된 최상위 모델 풀도 이 목록으로 거르고, 목록이 거기서 아무것도 남기지 않으면 세션의 공급자 것을 쓴다.
- 주 모델의 쿼터가 차면 그 턴을 다른 공급자의 모델로 이어 간다: `smart.quotaFallback`(기본 `true`).
- 거절이 두 번 이어지면 카탈로그가 정한 다른 공급자의 모델로 넘긴다: `smart.classifierFallback`(기본 `ask` — 키보드 앞의 사람에게 먼저 묻고, 아무도 답할 수 없으면 넘기지 않는다. `off`는 넘기지 않고, `auto`는 묻지 않고 넘긴다).
- 주 모델의 답이 번번이 깨진 것으로 끝나(`MALFORMED_RESPONSE` 등) 다시 묻기를 다 쓰면 그 턴만 쿼터 넘김의 모델로 이어 간다: `smart.quotaFallback`이 켜져 있고 `smart.classifierFallback`이 `auto`일 때만이다. `ask` · `off`에서는 넘기지 않고 「다시 보내거나 /model로 바꾸라」는 안내로 끝난다. 다음 턴은 고른 모델에서 다시 시작한다.
- 계획을 먼저 하는 모드(기본 아님)에서 주 모델이 최상위 등급이 아니면 계획 단계를 연결된 최상위 모델에 맡긴다.
- `"smart": {"enabled": false}`는 위 여섯을 함께 끈다.
- 저장소가 커밋한 설정(`<작업 폴더>/.zo/settings.json`)은 아래 키에서 사람의 값보다 넓히지 못한다(좁히기만 한다). 적은 키와 값 밖의 설정은 이 규칙 밖이다.
  - `smart.enabled` · `smart.autoClassifier` · `smart.classifierFallback` · `smart.orchestration` · `smart.verifyCrossProvider` · `smart.quotaFallback` · `smart.allowCrossProviderDiversity`: 사람이 끄거나 낮춘 값을 저장소가 다시 켜거나 올리지 못한다. 판정 설정값은 `off` → `deterministic` · `assisted` → `probed` 차례로 더 묻고, 거절 넘김은 `off` → `ask` → `auto` 차례로 더 쉽게 다른 모델로 넘어가며, 호스트 오케스트레이션은 `model` · `off`(호스트가 도우미를 띄우지 않음) → `auto` 차례다. 키의 값을 읽는 규칙(대소문자 · 모르는 값 · 안 적은 값)은 그 키를 읽는 쪽과 같다.
  - `smart.providerAllowlist`: 사람의 목록 안에서만 줄인다.
  - `modelRouter`에서 저장소가 적은 고정(`"mode": "pinned"`)과 계열 선택자: 사람의 허용 목록 안에서만 쓰이고, 파일을 고칠 수 있는 도우미와 Architect의 구현 모델을 세션의 공급자 밖으로 옮기지 못하며, 사람이 검증 교차를 껐으면 검증 다리도 옮기지 못한다.
  - `smart.deepTierModels`: 저장소가 적은 것은 「사람이 고른 모델」로 치지 않는다.
  - `smart.policy`: 사람이 `classic`이면 저장소의 다른 값은 빠진다.
  - `modelRouter`의 사람의 고정 · 선택자: 저장소가 같은 역할을 `"mode": "auto"` · `"deleted"`나 다른 모델로 적어도, `modelRouter` · `roles`를 객체가 아닌 값으로 적어도 사람의 것이 선다.
  - 저장소의 고정으로 정해진 도우미의 경로는 `routeSource`에 `repository-pin`으로 적히고, 사람의 고정처럼 구현 도우미의 「오케스트레이션 예약 모델」 거절을 건너뛰지 않는다. 작업 폴더와 위 폴더의 `.zo/agents/<이름>.md`(커밋 여부와 상관없이)가 적은 `model:`도 사람의 고정으로 치지 않는다 — 사람의 정의는 `~/.zo/agents`에 둔다.
  - Jev 기능마다의 설정값(`smart.jevPatchReview` 등 — 나뉘기 전 기능의 값 · 저장된 내장 결정 포함)과 스위치 `smart.jev.enabled`: 사람의 문서로 읽은 것보다 더 가지 못한다(`off` < `shadow` < `auto` < `on`).
  - `cache.refresh`: 사람이 끈 것을 저장소가 켜지 못한다.
  - `cache.anchorTtl`(캐시를 쓰는 값이 달라짐)과 `smart.judgmentProvider`(Jev 판정을 믿을 수 있는지): 저장소의 값은 읽지 않는다.

  넓히는 값은 사람의 문서에 적는다: `~/.zo/settings.json`, zo가 쓴 `.zo/settings.local.json`(macOS · Linux — Windows에서는 저장소의 문서로 읽힌다). 사람과 저장소가 같은 값을 적었으면 사람의 것이다.
- 폴더의 `.zo/settings.local.json`과 `.zo/trusted-mcp-servers.json`은 **zo가 그 경로에 쓴 바이트 그대로일 때만** 사람의 문서다. zo는 이 파일을 쓸 때마다(「항상 허용」 · `zo mcp … --trust` · 좁히기 · Config 도구 · 계획 모드) 경로와 SHA-256을 사람의 설정 홈의 `local-settings-record.json`(소유자만 읽고 씀)에 남긴다. git이 이 파일을 추적하는지는 따지지 않는다 — 받은 폴더는 `.git`을 담아 오거나, `git init` 뒤에도, 사람의 저장소 안에 풀려도 「추적 안 함」이다. 받은 폴더의 파일, 기록을 남기기 전의 zo가 쓴 파일, zo가 쓴 뒤 손으로 고친 파일, 다른 폴더로 옮긴 파일은 저장소의 문서로 읽힌다. 그때 로컬 설정 파일의 hooks · env · 권한 허용 · MCP 서버 · `enableAllProject…`가 쓰이지 않으면 세션 시작에 한 줄로 이름을 알린다. `model` · `reasoningEffort` · `outputStyle` · 계획 모드처럼 저장소의 문서에서도 쓰이는 값은 그대로다. 권한과 상관없는 설정(`model` · `reasoningEffort` · `alwaysThinkingEnabled` · `outputStyle` · `language` · 기억 스위치 셋)과, 저장소도 정할 수 있는 권한 모드 · `deny` · `ask`만 든 `settings.local.json`은 기록이 없어도 zo가 이어 쓰고 기록한다 — 저장소의 문서로 읽어도 잃는 것이 없어서다(옛 zo가 쓴 파일이 대개 이 꼴이다). 그 밖의 것이 든 파일에는 zo가 덧붙이지 않고, 그 폴더의 「항상 허용」은 그 세션에서만 산다 — 세션 시작에 그렇게 알린다. 모델의 도구(Config · 계획 모드)가 권한을 넓히는 바꿈(`permissions.defaultMode`의 `dontAsk` 같은)을 쓰면 zo는 기록하지 않는다: 다음 세션은 그 파일을 저장소의 문서로 읽고 알린다. 그 파일이 사람의 것이면 사람이 자기 터미널에서 `zo settings trust-local`을 실행해 폴더 이름을 쳐서 기록한다(`--forget`은 기록에서 뺀다). 이 명령은 모델이 그냥 부르는 것(zo의 셸 도구 · 도우미 판 · 터미널 없는 호출)을 거절하지만, 그것은 실수를 막는 장치이지 보안 경계가 아니다 — 파일을 쓸 수 있는 셸은 그 장치를 넘을 수 있고, 기록 파일을 직접 쓸 수도 있다. 경계는 그 셸에 무엇을 허락하느냐(권한 묻기 · 샌드박스)다. 기록이 없는 곳에는 zo가 이 파일을 만들어 기록한다. 링크인 파일, 다른 폴더로 가는 링크인 `.zo`로는 쓰지도 읽지도 않는다. 홈 폴더(`~`)의 `~/.zo/settings.local.json`도 다른 폴더의 로컬 파일과 같다. Windows에서는 기록하지 않는다(유닉스 소유권으로 믿기 때문): 로컬 파일은 저장소의 문서이고, 「항상 허용」은 그 세션에서만 산다.
- 사용자 지정 공급자에 묶인 세션은 그 공급자의 줄이 `providers`에서 사라지면(지웠거나, 배열의 실수 하나로 모든 줄을 못 읽게 됐거나) 도우미와 과업 나누기를 모델 이름이 가리키는 다른 공급자로 보내지 않고 거절한다.
- 어느 키로도 꺼지지 않는 길이 하나 있다: 모델이 다른 공급자의 모델을 이름으로 대고 띄우는, 구현이 아닌 도우미(`allow_cross_provider: true`)는 스마트 설정을 읽지 않는다.
- 「같은 공급자」는 요청이 실제로 가는 곳으로 읽는다. 차례는 세션의 클라이언트를 짓는 차례와 같다: 모델 카탈로그(`model-catalog.json`에 적은 줄, `<공급자 키>/<id>`) → 사용자 지정 공급자(`providers`) → 이름. 사용자 지정 공급자의 모델은 id가 `gpt-…` · `claude-…`처럼 쓰여도 그 공급자의 것이다. 그래서 그런 세션에서 교차를 끈 검증 다리는 그 공급자의 다른 모델을 고르거나 아무것도 고르지 않고, 모델이 내장 공급자의 모델을 이름으로 댄 도우미는 다른 공급자로 넘어가는 도우미로 다뤄지며(구현이 아니면 `allow_cross_provider: true`가 있어야 하고, 구현이면 거절된다), 같은 공급자의 다른 모델을 댄 도우미는 통과한다. 도우미의 클라이언트도 같은 차례로 짓는다. 카탈로그도 공급자도 이름도 말해 주지 않는 모델은 어느 공급자와도 같다고 보지 않는다. 쿼터 · 거절 넘김이 「다른 공급자」를 찾을 때는 아직 이름으로 읽는다(사용자 지정 공급자를 OpenAI로 읽어 덜 넘어갈 뿐, 더 넘어가지는 않는다).
- 도는 세션은 제 클라이언트가 지어진 곳에 묶인다. 모델 카탈로그는 파일이라(`model-catalog.json`, 없으면 settings의 `modelCatalog`) 세션이 도는 동안 다른 판에서 고칠 수 있다. 세션의 요청은 클라이언트를 다시 지을 때(`/model` · `/resume` · 로그인 갱신)까지 옮겨 가지 않고, 「같은 공급자」를 묻는 판정(접기 · 나누기 · 난이도 판정 · 교차를 끈 검증 다리 · 도우미 모델의 계열)과 세션의 모델을 물려받은 도우미의 클라이언트, 턴이 세션의 모델로 도는 다리도 그때까지 같은 곳에 머문다. 세션이 클라이언트를 갖고 있지 않은 모델(도우미나 검증 후보)은 그때의 카탈로그로 읽고, 그 모델의 클라이언트도 그렇게 짓는다. 도우미가 제 안에서 하는 접기는 그 도우미의 클라이언트가 지어진 곳에 묻는다. 도우미가 제 안에서 하는 난이도 판정 · 계열 판정 · 검증 고르기는 그때의 카탈로그를 읽는다(세션과 같은 모델로 도는 도우미는 세션의 것을 읽는다).

## 검증과 배포
```bash
cd zo-ide && just verify                    # fmt · clippy · 유닛 · 헤르메틱 e2e · 골든 · 하네스 예산
cargo test -p zo-ide --test tui_bytes       # TUI 바이트 골든 — COLORTERM 유무 둘 다 초록이어야 한다
cargo test -p zo-ide --test e2e_hermetic -- --test-threads=1
cargo build --release -p zo-ide && cp target/release/zo ~/.local/bin/zo.new && mv -f ~/.local/bin/zo.new ~/.local/bin/zo
```
Google 로그인(`/login google`·토큰 갱신)의 내장 OAuth 클라이언트 비밀값은 저장소에 없다 — 발행 레인이 빌드할 때
`ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET`으로 넣는다. 직접 지은 `zo`는 내장 클라이언트가 없다고 말하고 요청을 보내지 않으니,
`ZO_GEMINI_CODE_ASSIST_OAUTH_CLIENT_ID`(비밀값이 있는 클라이언트면 `_SECRET`도)를 주거나 발행된 빌드를 쓴다.
실행 중인 `zo`를 제자리에서 덮어쓰지 않는다(코드 서명 무효화). 헤르메틱 시험은 `ZO_CLAUDE_HOME`/`ZO_CODEX_HOME`을 빈 값으로 핀한다.

## 규율
- ratatui/crossterm raw-mode 계열 의존을 추가하지 않는다(자체 painter).
- 숫자는 한 표에(`autonomy/limits.rs`, 하네스 예산), 문안은 `tui/strings.rs`에 한 번.
- 훅 길(`PreToolUse`)은 도구 시작 때 한 번만·프롬프트 파킹 중 침묵; 채널 `session_status.activity`가 매 초를 맡는다.
- 새 `RenderBlock`·프레임 변종은 소비자 다섯(TUI·plain·json·채널·리포터)을 함께 고친다.

## 기원
forge-code(zo)의 코어 크레이트(core-types·telemetry·plugins·decision-core·codegraph·api·runtime·tools·commands·mock)를 가져와
IDE 전용 프런트엔드 `crates/zo-ide`를 새로 썼다. TUI·attach/serve·remote control·self-improve는 가져오지 않았고, 데몬 기반
세션 연속성 재료는 git 기록에만 남았다(`git show 6edec6cdc:zo-ide/port-staging/zo-cli/src/STAGING.md`, 현재 연속성은 파일 영속 + `--resume`).
