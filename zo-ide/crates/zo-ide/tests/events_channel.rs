//! 이벤트 채널 ↔ IDE 하네스 왕복.
//!
//! 손으로 흉내 낸 프레임이 아니라 IDE 가 **실제로 쓰는 클라이언트**
//! (부모 저장소 `crates/zerocode-harness`)를 dev-dep 으로 붙여 친다. 이 파일이
//! 초록이면 "하네스 무변경으로 붙는다"는 계약이 주장이 아니라 측정이다.

use std::sync::Arc;
use std::time::Duration;

use runtime::message_stream::{
    BlockId, PermissionChoice, PermissionDecision, PermissionPrompt, RenderBlock, ToolCallId,
    ToolCallStatus, ToolPreview, ToolResultBody,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use zerocode_harness::{method, Client, HarnessError, Incoming, ServeErrorKind};
use runtime::subagent_panes::{
    wait_for_turn_result_on, ChannelCoordinates, PaneBudget, PaneOutcome, Tmux, WaitClock,
    CHANNEL_FILE, TRANSCRIPT_FILE,
};
use zo_ide::ide::events::{
    self, Answer, Command, EventsChannel, EventsConfig, ResolvedBy, TurnOutcome,
};
use zo_ide::ide::render::PendingPrompt;

/// 한 프레임/응답을 기다리는 상한. 넘기면 테스트가 매달리는 대신 실패한다.
const PATIENCE: Duration = Duration::from_secs(5);

const SESSION: &str = "session-events-test";

async fn open(token: Option<&str>) -> EventsChannel {
    let config = EventsConfig {
        bind: "127.0.0.1:0".to_string(),
        token: token.map(str::to_string),
        session_id: SESSION.to_string(),
        addr_file: None,
        discovery_file: None,
    };
    let mut channel = EventsChannel::bind(&config).await.expect("loopback bind");
    channel.serve(&config).expect("serve");
    channel
}

/// 창이 요청마다 새 연결을 여는 것과 같은 모양(`zerocode-shell::with_client`).
async fn connect(events: &EventsChannel, token: Option<&str>) -> Client {
    Client::connect(&events.local_addr().to_string(), token.map(str::to_string))
        .await
        .expect("connect")
}

/// 패인이 파킹한 프롬프트와 그 답을 받는 쪽 — 런타임이 서 있는 자리다.
fn parked_permission(block_id: u64) -> (RenderBlock, PendingPrompt, oneshot::Receiver<PermissionDecision>) {
    let (responder, runtime_side) = oneshot::channel();
    let prompt = PermissionPrompt {
        id: BlockId(block_id),
        tool_call_id: ToolCallId(String::new()),
        file_target: None,
        tool_name: "Bash".to_string(),
        reasoning: "run cargo test".to_string(),
        audit_hint: Some("[y] Allow once  [n] Deny".to_string()),
        risk_level: None,
        choices: vec![
            PermissionChoice {
                key: 'y',
                label: "Allow once".to_string(),
                decision: PermissionDecision::AllowOnce,
            },
            PermissionChoice {
                key: 'n',
                label: "Deny".to_string(),
                decision: PermissionDecision::Deny,
            },
        ],
        person_only: false,
        question: None,
        responder,
    };
    // 채널에 실을 블록과 패인이 파킹하는 프롬프트는 **같은 프롬프트**여야
    // 하는데 `PermissionPrompt` 는 responder 를 쥐고 있어 Clone 이 없다.
    // 그래서 프레임을 만드는 쪽에는 responder 만 다른 쌍둥이를 준다 —
    // 프레임에 실리는 것은 responder 가 아니라 이름·사유·선택지뿐이다.
    let (twin_responder, _unused) = oneshot::channel();
    let twin = RenderBlock::PermissionPrompt(PermissionPrompt {
        id: BlockId(block_id),
        tool_call_id: ToolCallId(String::new()),
        file_target: None,
        tool_name: prompt.tool_name.clone(),
        reasoning: prompt.reasoning.clone(),
        audit_hint: prompt.audit_hint.clone(),
        risk_level: prompt.risk_level,
        choices: prompt.choices.clone(),
        person_only: prompt.person_only,
        question: prompt.question.clone(),
        responder: twin_responder,
    });
    (twin, PendingPrompt::Permission(prompt), runtime_side)
}

async fn next_frame_of(client: &mut Client, wanted: &str) -> Value {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let incoming = tokio::time::timeout_at(deadline, client.next_incoming())
            .await
            .unwrap_or_else(|_| panic!("no {wanted} frame within {PATIENCE:?}"))
            .expect("read")
            .expect("stream stayed open");
        if let Incoming::Frame(frame) = incoming {
            if frame.get("type").and_then(Value::as_str) == Some(wanted) {
                return frame;
            }
        }
    }
}

/// 창이 붙어서 실제로 하는 일 한 바퀴: 정체 확인 → 구독 → 권한 프레임 →
/// 두 번째 연결로 `permission.respond` → 패인의 파킹이 그 결정으로 풀린다 →
/// Stop 이 취소 명령으로 도착한다.
#[tokio::test]
async fn the_harness_client_drives_a_pane_permission_and_a_stop() {
    let channel = Arc::new(open(None).await);
    channel.set_history(&[zo_ide::session::plain_session::ReplayItem::User(
        "첫 물음".to_string(),
    )]);

    // 1. `zerocode-lane` 의 정체 확인이 쓰는 그 메서드.
    let mut client = connect(&channel, None).await;
    let listed = client.call(method::LIST, json!({})).await.expect("list");
    assert_eq!(
        listed[0]["id"].as_str(),
        Some(SESSION),
        "정체 확인이 세션을 찾지 못하면 창은 이 패인을 세션 서버로 인정하지 않는다"
    );

    // 2. 구독 — 하네스는 하이드레이션에서 세션 이름을 읽는다.
    let name = client.session_name(SESSION).await.expect("subscribe");
    assert_eq!(name.as_deref(), Some("첫 물음"));

    // 3. 턴이 시작되고 권한 프롬프트가 뜬다.
    let turn = channel.begin_turn();
    let started = next_frame_of(&mut client, "turn").await;
    assert_eq!(started["phase"], json!("start"));
    assert_eq!(started["turn_id"], json!(turn));

    let (block, parked, runtime_side) = parked_permission(0);
    let prompt_id = channel.publish(&block).expect("a prompt frame carries an id");
    let frame = next_frame_of(&mut client, "permission_prompt").await;
    assert_eq!(frame["prompt_id"], json!(prompt_id));
    assert_eq!(frame["tool_name"], json!("Bash"));
    assert_eq!(frame["choices"][0]["decision"], json!("allow_once"));

    // 4. 창은 두 번째 연결로 답한다(첫 연결은 스트림 중이므로) — IDE 의
    //    `respond_permission` 이 하는 그대로.
    let waiting = tokio::spawn({
        let channel = Arc::clone(&channel);
        async move { channel.answer(prompt_id).await }
    });
    connect(&channel, None)
        .await
        .respond_to_permission(prompt_id, "allow_once")
        .await
        .expect("permission.respond");

    let answer = tokio::time::timeout(PATIENCE, waiting)
        .await
        .expect("the front-end sees the answer")
        .expect("join")
        .expect("an answer, not a retirement");
    assert_eq!(answer, Answer::Permission(PermissionDecision::AllowOnce));

    // 5. 패인에 파킹된 프롬프트가 그 결정으로 풀린다 — 런타임이 답을 받는다.
    assert!(events::resolve_pending(parked, &answer));
    assert_eq!(
        runtime_side.await.expect("runtime side"),
        PermissionDecision::AllowOnce
    );
    channel.retire_prompt(prompt_id, ResolvedBy::Ide);
    let resolved = next_frame_of(&mut client, "prompt_resolved").await;
    assert_eq!(resolved["prompt_id"], json!(prompt_id));

    // 6. Stop 버튼.
    let stopped = connect(&channel, None)
        .await
        .call(method::CANCEL_TURN, json!({ "turn_id": turn }))
        .await
        .expect("cancel_turn");
    assert_eq!(stopped["cancelled"], json!(true));
    assert_eq!(
        channel.take_incoming(),
        vec![Command::CancelTurn {
            turn_id: Some(turn)
        }]
    );

    channel.end_turn(turn, TurnOutcome::Cancelled, None);
    let ended = next_frame_of(&mut client, "turn").await;
    assert_eq!(ended["phase"], json!("end"));
    assert_eq!(ended["outcome"], json!("cancelled"));
}

/// 토큰이 걸린 채널은 틀린 비밀을 `-32002` 로 돌려보낸다. 하네스는 그 코드를
/// `Unauthorized` 로 읽고, `zerocode-lane` 의 프로브는 그것만을 "세션 서버이되
/// 우리 토큰을 거부함"으로 읽는다 — 다른 코드로 답하면 창은 이 패인을 남의
/// 서비스로 오인한다.
#[tokio::test]
async fn a_wrong_token_is_refused_with_the_code_the_window_reads() {
    let channel = open(Some("s3cret")).await;

    let mut wrong = connect(&channel, Some("not-the-secret")).await;
    let refused = wrong
        .call(method::LIST, json!({}))
        .await
        .expect_err("a wrong token must not pass");
    match refused {
        HarnessError::Rpc { code, kind, .. } => {
            assert_eq!(code, -32002);
            assert_eq!(kind, ServeErrorKind::Unauthorized);
        }
        other => panic!("unexpected error: {other}"),
    }

    let mut right = connect(&channel, Some("s3cret")).await;
    assert!(right.call(method::LIST, json!({})).await.is_ok());
}

/// 다른 토큰으로 온 IDE 의 답은 `-32002` 로 돌아가고 물음은 그대로 열려 있다 —
/// 그래서 패인의 번호 메뉴가 같은 물음에 답할 수 있다. 창 카드가 거절된 답 아래에
/// 「터미널에서 번호로 답할 수 있다」고 말하는 근거가 이것이다(t-49081: 셸에 친
/// zo 는 제 토큰을 만들어 발견 파일에 적는데, 창은 그 채널에 자기 토큰으로 답했다).
#[tokio::test]
async fn a_refused_ide_answer_leaves_the_question_for_the_pane() {
    let channel = open(Some("bearer-this-pane-made")).await;
    let (block, parked, runtime_side) = parked_permission(0);
    let prompt_id = channel.publish(&block).expect("prompt id");

    let refused = connect(&channel, Some("bearer-the-window-hands-out"))
        .await
        .respond_to_permission(prompt_id, "allow_once")
        .await
        .expect_err("another bearer must not answer the question");
    assert_eq!(
        refused.to_string(),
        "permission.respond failed (-32002): missing or wrong token for this events channel",
        "the card shows this sentence as it comes"
    );

    let listed = connect(&channel, Some("bearer-this-pane-made"))
        .await
        .call(method::LIST, json!({}))
        .await
        .expect("list");
    assert_eq!(
        listed[0][runtime::subagent_panes::LIST_ASKING].as_u64(),
        Some(1),
        "a refused answer closed the question the pane still shows"
    );

    // 패인에서 번호를 누른 것과 같은 길: 파킹이 풀리고 IDE 쪽 물음은 내려간다.
    assert!(events::resolve_pending(
        parked,
        &Answer::Permission(PermissionDecision::AllowOnce)
    ));
    channel.retire_prompt(prompt_id, ResolvedBy::Pane);
    assert_eq!(runtime_side.await.expect("runtime side"), PermissionDecision::AllowOnce);
}

/// 패인에서 사람이 먼저 y 를 눌렀다면 창의 늦은 답은 거절돼야 한다 — 은퇴한
/// `prompt_id` 를 조용히 받아 주면 답이 두 번 세어진다.
#[tokio::test]
async fn the_pane_answering_first_retires_the_prompt() {
    let channel = open(None).await;
    let (block, parked, runtime_side) = parked_permission(0);
    let prompt_id = channel.publish(&block).expect("prompt id");
    // 답을 기다리는 물음은 정체 확인 답에 실린다 — 부모 zo 는 이것으로 사람을
    // 기다리는 패인을 멈춘 패인과 가른다(t-11458).
    let asking = |listed: Value| listed[0][runtime::subagent_panes::LIST_ASKING].as_u64();
    let listed = connect(&channel, None).await.call(method::LIST, json!({})).await.expect("list");
    assert_eq!(asking(listed), Some(1), "an open prompt is counted");

    // 패인 쪽 승리: 파킹된 프롬프트가 제 responder 로 답하고, 프런트엔드가
    // 채널에서 그 프롬프트를 내린다.
    assert!(events::resolve_pending(
        parked,
        &Answer::Permission(PermissionDecision::Deny)
    ));
    channel.retire_prompt(prompt_id, ResolvedBy::Pane);
    assert_eq!(runtime_side.await.expect("runtime side"), PermissionDecision::Deny);

    let late = connect(&channel, None)
        .await
        .respond_to_permission(prompt_id, "allow_always")
        .await
        .expect_err("a retired prompt takes no answer");
    match late {
        HarnessError::Rpc { kind, .. } => assert_eq!(kind, ServeErrorKind::NoSuchSession),
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(channel.live_prompts(), 0);
    let listed = connect(&channel, None).await.call(method::LIST, json!({})).await.expect("list");
    assert_eq!(asking(listed), Some(0), "an answered prompt is not waited on");
}

/// A prompt only a person may answer says so on the frame the window reads:
/// `person_only: true`. The window reads that key and does not infer it from
/// the choices — a lasting allow can be missing for another reason. An
/// ordinary prompt's frame gains no key, so a frame from a zo older than the
/// key reads the same as one that says no.
#[tokio::test]
async fn a_person_only_prompt_says_so_on_the_frame_the_window_reads() {
    let channel = Arc::new(open(None).await);
    let mut client = connect(&channel, None).await;
    client.session_name(SESSION).await.expect("subscribe");

    let (ordinary, _parked, _runtime_side) = parked_permission(0);
    let ordinary_id = channel.publish(&ordinary).expect("prompt id");
    let frame = next_frame_of(&mut client, "permission_prompt").await;
    assert!(frame.get("person_only").is_none(), "an ordinary prompt carries no `person_only`: {frame}");
    channel.retire_prompt(ordinary_id, ResolvedBy::Pane);
    next_frame_of(&mut client, "prompt_resolved").await;

    let (block, _parked, _runtime_side) = parked_permission(1);
    let RenderBlock::PermissionPrompt(mut asked) = block else {
        panic!("the fixture is a permission prompt");
    };
    asked.person_only = true;
    channel.publish(&RenderBlock::PermissionPrompt(asked)).expect("prompt id");
    let frame = next_frame_of(&mut client, "permission_prompt").await;
    assert_eq!(frame["person_only"], json!(true), "{frame}");
    assert_eq!(frame["tool_name"], json!("Bash"), "it is still a tool prompt: {frame}");
}

/// A question zo puts to the person itself — the refusal ladder's "switch
/// models?" — crosses the channel as a question (t-17474). The frame is still
/// a `permission_prompt` and is answered on the same road, `permission.respond`
/// with a decision tag, so a window that answers permissions answers it; what
/// it adds is `kind`, `topic` and `title`, and it drops the tool name and the
/// risk line a tool prompt carries. A tool prompt's frame gains no key.
#[tokio::test]
async fn a_question_zo_puts_to_the_person_crosses_the_channel_as_a_question() {
    let channel = Arc::new(open(None).await);
    let mut client = connect(&channel, None).await;
    client.session_name(SESSION).await.expect("subscribe");

    // A tool prompt, first: no key of the three.
    let (block, _parked, _runtime_side) = parked_permission(0);
    let tool_id = channel.publish(&block).expect("prompt id");
    let tool_frame = next_frame_of(&mut client, "permission_prompt").await;
    assert_eq!(tool_frame["tool_name"], json!("Bash"));
    for absent in ["kind", "topic", "title"] {
        assert!(tool_frame.get(absent).is_none(), "a tool prompt carries no `{absent}`: {tool_frame}");
    }
    channel.retire_prompt(tool_id, ResolvedBy::Pane);
    next_frame_of(&mut client, "prompt_resolved").await;

    // The question.
    let (responder, _unused) = oneshot::channel();
    let question = RenderBlock::PermissionPrompt(PermissionPrompt {
        id: BlockId(1),
        tool_call_id: ToolCallId(String::new()),
        file_target: None,
        tool_name: String::new(),
        reasoning: "The safety classifier declined the answer twice. Continue this turn on the \
                    category's route?"
            .to_string(),
        audit_hint: None,
        risk_level: None,
        choices: vec![
            PermissionChoice {
                key: 'y',
                label: "Switch, and from now on".to_string(),
                decision: PermissionDecision::AllowAlways,
            },
            PermissionChoice {
                key: 'o',
                label: "Switch for this turn".to_string(),
                decision: PermissionDecision::AllowOnce,
            },
            PermissionChoice {
                key: 'n',
                label: "Stay".to_string(),
                decision: PermissionDecision::Deny,
            },
        ],
        person_only: false,
        question: Some(runtime::permission::PromptQuestion {
            topic: "model_switch".to_string(),
            title: "Switch models?".to_string(),
        }),
        responder,
    });
    let prompt_id = channel.publish(&question).expect("a prompt frame carries an id");
    let frame = next_frame_of(&mut client, "permission_prompt").await;
    assert_eq!(frame["prompt_id"], json!(prompt_id));
    assert_eq!(frame["kind"], json!("question"));
    assert_eq!(frame["topic"], json!("model_switch"));
    assert_eq!(frame["title"], json!("Switch models?"));
    assert_eq!(frame["tool_name"], json!(""), "no tool: {frame}");
    assert!(frame["audit_hint"].is_null(), "and no risk line: {frame}");
    assert_eq!(frame["choices"][0]["decision"], json!("allow_always"));
    assert_eq!(frame["choices"][1]["decision"], json!("allow_once"));
    assert_eq!(frame["choices"][2]["decision"], json!("deny"));

    // The answer comes back on the road a permission does.
    let waiting = tokio::spawn({
        let channel = Arc::clone(&channel);
        async move { channel.answer(prompt_id).await }
    });
    connect(&channel, None)
        .await
        .respond_to_permission(prompt_id, "allow_once")
        .await
        .expect("permission.respond");
    let answer = tokio::time::timeout(PATIENCE, waiting)
        .await
        .expect("the front-end sees the answer")
        .expect("join")
        .expect("an answer, not a retirement");
    assert_eq!(answer, Answer::Permission(PermissionDecision::AllowOnce));
}

fn tool_call(call: &str, status: ToolCallStatus) -> RenderBlock {
    RenderBlock::ToolCall {
        id: BlockId(1),
        tool_call_id: ToolCallId(call.to_string()),
        name: "bash".to_string(),
        summary: "cargo build".to_string(),
        preview: ToolPreview::Bash {
            description: None,
            command: "cargo build".to_string(),
        },
        input_print: None,
        status,
    }
}

fn tool_result(call: &str) -> RenderBlock {
    RenderBlock::ToolResult {
        id: BlockId(2),
        tool_call_id: ToolCallId(call.to_string()),
        is_error: false,
        body: ToolResultBody::Text {
            content: "Finished".to_string(),
            truncated: false,
        },
    }
}

/// 도는 도구 호출도 정체 확인 답에 실린다 — 컴파일 하나가 대화 기록에 한 줄도
/// 안 쓰고 한 시간을 돌아도, 부모 zo 는 이 숫자로 그 판을 멈춘 판이 아니라
/// 일하는 판으로 읽는다(t-12076). 호출은 시작 블록으로 세어지고 결과 블록이나
/// 끝 상태로 지워지며, 턴이 끝나면 남은 것도 함께 지워진다: 결과가 안 온 호출이
/// 다음 턴까지 「일하는 중」으로 서 있으면 멈춘 판이 영영 안 끊긴다.
#[tokio::test]
async fn a_pane_running_a_tool_call_says_so_on_the_liveness_probe() {
    let channel = open(None).await;
    let running = |listed: Value| listed[0][runtime::subagent_panes::LIST_RUNNING].as_u64();
    let listed = || async {
        connect(&channel, None)
            .await
            .call(method::LIST, json!({}))
            .await
            .expect("list")
    };
    assert_eq!(running(listed().await), Some(0), "nothing runs before a call starts");

    // 인자가 아직 스트리밍 중인 호출은 도는 호출이 아니다.
    let _ = channel.publish(&tool_call("call-1", ToolCallStatus::Pending));
    assert_eq!(running(listed().await), Some(0), "a call still being written is not running");

    let _ = channel.publish(&tool_call("call-1", ToolCallStatus::Running));
    let _ = channel.publish(&tool_call("call-2", ToolCallStatus::Running));
    // 같은 호출을 두 번 알려도 한 번으로 센다.
    let _ = channel.publish(&tool_call("call-2", ToolCallStatus::Running));
    assert_eq!(running(listed().await), Some(2), "each running call is counted once");

    let _ = channel.publish(&tool_result("call-1"));
    assert_eq!(running(listed().await), Some(1), "a returned call is no longer running");
    let _ = channel.publish(&tool_call("call-2", ToolCallStatus::Cancelled));
    assert_eq!(running(listed().await), Some(0), "a cancelled call is no longer running");

    // 결과가 끝내 안 온 호출은 턴과 함께 내려간다.
    let turn = channel.begin_turn();
    let _ = channel.publish(&tool_call("call-3", ToolCallStatus::Running));
    assert_eq!(running(listed().await), Some(1));
    channel.end_turn(turn, TurnOutcome::Cancelled, None);
    assert_eq!(running(listed().await), Some(0), "a turn that ends takes its running calls with it");
}

/// 부모의 시계가 한 걸음씩 가는 대기 — 한 걸음에 창이 한 번 움직이고, 자식 쪽
/// 사정은 `on_rest` 가 그 걸음에 맞춰 만든다.
struct SteppedClock<'a> {
    at: std::cell::Cell<std::time::Instant>,
    started: std::time::Instant,
    step: Duration,
    on_rest: &'a dyn Fn(Duration),
}

impl WaitClock for SteppedClock<'_> {
    fn now(&self) -> std::time::Instant {
        self.at.get()
    }

    fn rest(&self, _interval: Duration) {
        self.at.set(self.at.get() + self.step);
        (self.on_rest)(self.at.get().duration_since(self.started));
    }
}

/// 길 전체를 진짜 채널로 한 번 — 부모의 조용함 시계가 **진짜** 자식 채널의
/// `session.list` 를 읽는다(t-12076). 자식은 대화 기록에 한 줄도 안 쓰는 빌드를
/// 부모의 시계로 두 시간 반 돌리고, 부모는 그동안 그 판을 닫지 않는다. 호출이
/// 끝난 뒤에야 조용함이 다시 세어지고, 그때부터 한 시간이 지나면 닫는다.
/// 러너 쪽 시험은 가짜 채널로 같은 것을 말하고, 이 시험은 두 쪽이 같은 말을 쓰는지
/// (필드 이름·세는 법)를 맞춘다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parents_quiet_clock_stands_still_while_the_real_channel_reports_a_running_call() {
    let channel = Arc::new(open(None).await);
    let directory = tempfile::tempdir().expect("tempdir");
    let child = directory.path().join("agent-1");
    std::fs::create_dir_all(&child).expect("mkdir");
    ChannelCoordinates {
        addr: channel.local_addr().to_string(),
        token: None,
        session_id: SESSION.to_string(),
    }
    .write(&child.join(CHANNEL_FILE))
    .expect("discovery file");
    // 판이 자기 대화 기록의 자리를 알린 상태 — 시작 때 있던 줄은 진행이 아니다.
    let transcript = child.join("session.jsonl");
    std::fs::write(&transcript, "{\"type\":\"user\"}\n").expect("transcript");
    std::fs::write(child.join(TRANSCRIPT_FILE), transcript.display().to_string())
        .expect("name the transcript");

    let quiet = Duration::from_secs(60 * 60);
    let call_takes = Duration::from_secs(150 * 60);
    let waiting = tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let build_started = std::cell::Cell::new(false);
        let build_ended = std::cell::Cell::new(false);
        let child_side = |elapsed: Duration| {
            if !build_started.replace(true) {
                let _ = channel.publish(&tool_call("build", ToolCallStatus::Running));
            }
            if elapsed > call_takes && !build_ended.replace(true) {
                let _ = channel.publish(&tool_result("build"));
            }
        };
        let clock = SteppedClock {
            at: std::cell::Cell::new(started),
            started,
            step: Duration::from_secs(60),
            on_rest: &child_side,
        };
        // 물어볼 수 없는 multiplexer 는 판이 죽었다는 증거가 아니다 — 판은 늘 산다.
        let tmux = Tmux::at("/nonexistent/tmux-that-is-not-there");
        let budget = PaneBudget::Quiet {
            limit: quiet,
            ask_every: Duration::from_secs(10),
            ask_timeout: Duration::from_secs(3),
        };
        let outcome = wait_for_turn_result_on(&clock, &tmux, &child, "%9", 1, budget, &|| false, &|| {});
        (outcome, clock.at.get().duration_since(started))
    });
    let (outcome, waited) = waiting.await.expect("the wait");
    assert_eq!(outcome, PaneOutcome::TimedOut, "a pane that never goes on is still ended");
    assert_eq!(
        waited,
        call_takes + quiet,
        "the parent's quiet budget counts from the last look that saw the build running"
    );
}

/// 도는 턴이 없으면 스티어는 거절된다(`-32003`), 있으면 명령으로 도착한다.
#[tokio::test]
async fn steering_only_lands_while_a_turn_is_running() {
    let channel = open(None).await;

    let denied = connect(&channel, None)
        .await
        .steer(SESSION, "잠깐", None)
        .await
        .expect_err("nothing to steer");
    match denied {
        HarnessError::Rpc { kind, .. } => assert_eq!(kind, ServeErrorKind::SteerDenied),
        other => panic!("unexpected error: {other}"),
    }

    let turn = channel.begin_turn();
    let mut client = connect(&channel, None).await;
    let (reply, command) = tokio::time::timeout(PATIENCE, async {
        tokio::join!(client.steer(SESSION, "대신 이걸 봐", Some(turn)), channel.next_command())
    })
    .await
    .expect("a live steer is acknowledged as soon as the pane takes it");
    assert_eq!(reply.expect("steer"), json!({"turn_id":turn, "receipt":"consumed"}));
    assert_eq!(
        command,
        Command::Steer {
            text: "대신 이걸 봐".to_string()
        }
    );
    assert!(channel.take_incoming().is_empty());
}

#[tokio::test]
async fn capabilities_cross_the_real_harness_and_reconnect_without_changing_info() {
    use zo_ide::ide::channel::{auth::TokenPolicy, server, state::ChannelState};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let state = Arc::new(ChannelState::new(SESSION.into()));
    state.update_capabilities(|s| s.identity["session_id"] = json!("active-session"));
    let server = tokio::spawn(server::accept_loop(listener, Arc::clone(&state), TokenPolicy::new(Some("wire-secret".into()))));
    let mut client = Client::connect(&address,Some("wire-secret".into())).await.unwrap();
    let before = client.call(method::INFO,json!({})).await.unwrap();
    let snapshot = client.call("session.capabilities",json!({})).await.unwrap();
    assert_eq!(snapshot["protocol"]["major"],1);
    assert_eq!(snapshot["revision"],1);
    assert!(!snapshot.to_string().contains("wire-secret"));
    let hydration = client.subscribe(SESSION,true).await.unwrap();
    assert_eq!(hydration["history"].as_array().unwrap().last().unwrap()["revision"],1);
    state.update_capabilities(|s| s.identity["session_id"] = json!("resumed-session"));
    let live = next_frame_of(&mut client,"session_capabilities").await;
    assert_eq!(live["revision"],2);
    assert!(live.get("jsonrpc").is_none());
    let mut reconnected = Client::connect(&address,Some("wire-secret".into())).await.unwrap();
    let history = reconnected.subscribe(SESSION,true).await.unwrap();
    assert_eq!(history["history"].as_array().unwrap().last(),Some(&live));
    assert_eq!(reconnected.call(method::INFO,json!({})).await.unwrap(),before);
    let mut denied = Client::connect(&address,None).await.unwrap();
    assert!(denied.call("session.capabilities",json!({})).await.is_err());
    server.abort();
}

/// `PushNotification` on the window road (t-2943): the block the surface
/// sends becomes a `notify` frame the subscribed window reads verbatim —
/// title, body, level and the road word — and `has_subscribers` is the fact
/// the surface judges that road by: false on a bare channel, true once the
/// window's client has subscribed.
#[tokio::test]
async fn a_push_notification_reaches_the_subscribed_window_as_a_notify_frame() {
    use runtime::message_stream::{NotificationRoad, SystemLevel};

    let channel = open(None).await;
    assert!(
        !channel.has_subscribers(),
        "a channel nobody subscribed to must not count as a window"
    );

    let mut client = connect(&channel, None).await;
    let _ = client.session_name(SESSION).await.expect("subscribe");
    assert!(channel.has_subscribers(), "the subscribed window is a reader");

    let block = RenderBlock::Notification {
        id: BlockId(3),
        title: "zo · api".to_string(),
        body: "Build is green; merge when you are back".to_string(),
        level: SystemLevel::Info,
        road: NotificationRoad::Window,
    };
    assert_eq!(channel.publish(&block), None, "a notification is not a prompt");

    let frame = next_frame_of(&mut client, "notify").await;
    assert_eq!(frame["id"], json!(3));
    assert_eq!(frame["title"], json!("zo · api"));
    assert_eq!(frame["body"], json!("Build is green; merge when you are back"));
    assert_eq!(frame["level"], json!("info"));
    assert_eq!(frame["road"], json!("window"));
    assert!(
        frame.get("jsonrpc").is_none(),
        "a render frame never wears the JSON-RPC envelope"
    );
}

/// A client that already knows the bound address is not answered before the
/// channel serves, and its first subscribe then hydrates the state installed
/// in between. Neither the address file nor the discovery record exists
/// until then.
#[tokio::test]
async fn a_client_at_a_bound_address_hears_the_installed_state_once_the_channel_serves() {
    let dir = tempfile::tempdir().expect("scratch directory");
    let config = EventsConfig {
        bind: "127.0.0.1:0".to_string(),
        token: Some("serve-token".to_string()),
        session_id: SESSION.to_string(),
        addr_file: Some(dir.path().join("events.addr")),
        discovery_file: Some(dir.path().join("zo-events-1.addr")),
    };
    let mut channel = EventsChannel::bind(&config).await.expect("bind");
    assert!(!dir.path().join("events.addr").exists(), "address published before serve");
    assert!(!dir.path().join("zo-events-1.addr").exists(), "discovery published before serve");

    let address = channel.local_addr().to_string();
    let waiting = async {
        let mut client = Client::connect(&address, Some("serve-token".to_string()))
            .await
            .expect("connect");
        client.subscribe(SESSION, true).await.expect("subscribe")
    };
    tokio::pin!(waiting);
    // A bounded negative wait: nothing reads this connection yet.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut waiting).await.is_err(),
        "a request was answered before the channel served"
    );

    let turn = channel.begin_turn();
    channel.serve(&config).expect("serve");
    assert!(dir.path().join("events.addr").exists());
    assert!(dir.path().join("zo-events-1.addr").exists());
    assert!(channel.serve(&config).is_err(), "a channel serves once");

    let hydrated = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the waiting client was answered after serve");
    let history = hydrated["history"].as_array().expect("history");
    assert!(
        history.iter().any(|frame| frame["type"] == "turn"),
        "the first subscribe missed the state installed before serve (turn {turn}): {history:?}"
    );
}
