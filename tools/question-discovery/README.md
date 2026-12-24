# question-discovery — 검토한 Jev 응답으로 질문 비교하기

`review.py`는 `zo jev export`의 입력·응답과 명시적인 검토 결과를 읽는다. 같은 입력은 작업 공간이나 질문 문구가 달라도 개발/보류 양쪽에 놓지 않는다. 한 실행은 기능·루브릭·응답 모델·검토 출처를 하나씩 고정한다. 개발용 파일에만 정답을 내주고, 최종 비교는 후보를 고정한 뒤 한 번만 연다. 같은 입력의 복수 응답으로 좋은 결과를 고르는 후보 파일은 거절한다.

```sh
zo jev export --seat skill_suggestion --json > /tmp/jev-reviewed.json
python3 tools/question-discovery/review.py prepare /tmp/jev-reviewed.json /tmp/jev-study \
  --seat skill_suggestion --rubric 3 --model jev-1.13.0 --reviewer human
```

`development.json`을 보고 후보 파일을 작성한다. 후보는 질문의 시작 문구만 바꾸며 타입·선택지·입력은 그대로 비교한다. 예를 들어 `/tmp/jev-candidate.json`은 아래 모양이다. `from`은 실제 개발 사례의 질문에 있는 문구여야 한다.

```json
{
  "schemaVersion": 1,
  "seat": "skill_suggestion",
  "baseRubricVersion": 3,
  "rubricVersion": 4,
  "model": "jev-1.13.0",
  "rewrites": [{"from": "Which of `skills`, if any, is the right one to load for `task`?", "to": "Which of `skills` does `task` need before its first step, if any?"}]
}
```

```sh
python3 tools/question-discovery/review.py requests /tmp/jev-study \
  --candidate /tmp/jev-candidate.json > /tmp/jev-development-requests.json
```

요청 파일을 실행하는 단계는 기존 Jev 설정·작업 공간 동의·`smart.jev.labelDrafts`가 허용할 때만 보낸다. 출력 홈은 새 경로여야 한다. 예시는 개발 요청이며, **유료 API 요청**이 나간다. 키는 기존 설정으로 찾는다. 에이전트를 새로 실행하지 않는다.

```sh
ZEROCODE_JEV_REVIEW_PLAN=/tmp/jev-development-requests.json \
ZEROCODE_JEV_REVIEW_OUTPUT=/tmp/jev-development-records \
cargo test --manifest-path zo-ide/Cargo.toml -p tools --lib \
  review_replay::replay_frozen_review_requests -- --ignored --nocapture --test-threads=1
```

기본 한도는 요청 32회·예상 API 비용 $4이다. `ZEROCODE_JEV_REVIEW_CAP`(최대 300)과 `ZEROCODE_JEV_REVIEW_SPEND_USD`(최대 $4)로 낮추거나 요청 수를 지정한다. 호출당 재시도는 없고, 비용이 미확정이거나 예약량을 넘으면 다음 요청을 중지한다. 가격의 발표일·사용량·예상 비용은 출력 홈의 `replay.jsonl`에 남는다. 이 비용은 연구 실행의 영수증이며 운영 기능의 승격 원장에 섞지 않는다.

기존 검토 CLI를 출력 홈에 대면 재생한 사례를 읽고 결과를 기록할 수 있다. `outcome`의 `--reviewer`는 실제 근거의 출처로 지정한다. 재생 단계는 정답을 만들지 않는다.

```sh
ZO_CONFIG_HOME=/tmp/jev-development-records zo jev review --json
# 각 사례를 확인하고 zo jev outcome <case-id> --question <id> --correct ... --reviewer ... --note ... 로 기록한다.
ZO_CONFIG_HOME=/tmp/jev-development-records zo jev export --json > /tmp/jev-development-results.json
python3 tools/question-discovery/review.py evaluate /tmp/jev-study /tmp/jev-development-results.json \
  --development --candidate /tmp/jev-candidate.json
python3 tools/question-discovery/review.py freeze /tmp/jev-study --candidate /tmp/jev-candidate.json
python3 tools/question-discovery/review.py requests /tmp/jev-study --heldout > /tmp/jev-heldout-requests.json
```

보류 요청도 **별도의 새 출력 홈**으로 재생·검토·내보낸 뒤 `evaluate`를 `--development` 없이 실행한다. 고정 전 응답, 누락된 검토, 바뀐 원본·모델·후보는 최종 점수로 받지 않는다. 같은 보류 사례를 다른 연구에서 다시 쓰면 새로운 독립 증거가 아니다.

```sh
python3 tools/question-discovery/review.py evaluate /tmp/jev-study /tmp/jev-heldout-results.json
python3 tools/question-discovery/review.py result /tmp/jev-study
```

`ready_for_code_review`는 검토한 사례에서 입력 묶음별 짝 비교가 개선을 지지했다는 뜻이다. 운영 적용·전체 트래픽 정확도·시간이나 비용 절감을 뜻하지 않는다. 운영 질문을 바꿀 때는 고정된 문구와 다음 루브릭 버전을 코드에 반영하고 기능 검사와 시간·비용 비교를 함께 통과시킨다. 되돌릴 때도 기존 루브릭 판정 기록과 버전 경계를 유지한다.

## 검토 기록의 독립 묶음과 보관

검토 연구의 독립 묶음은 입력 문자열이 아니라 캡처 시점의 실제 세션·과업
출처(`originGroup`)다. 같은 출처의 다른 턴과, 서로 다른 출처의 같은 입력은
연결된 한 묶음으로 나누고 채점한다. 출처가 없는 이전 기록은 계속 검토하고
내보낼 수 있지만, 독립 표본으로 간주하거나 보류 평가의 합격 근거로 쓰지
않는다. 세션 이름은 로컬에서 해시로 묶으며 Jev 요청에는 추가하지 않는다.

활성 검토 기록의 512건 한도는 보관 명령으로 관리한다.
`zo jev archive <새로운-보관파일> --seat <기능> --rubric-version <판>`은
선택한 기록과 모든 검토자의 결과를 새 비공개 JSON 파일에 완전히 저장하고
동기화한 뒤 활성 공간을 비운다. 기본값은 모든 질문을 검토한 기록만이며,
미검토 기록까지 옮기려면 `--include-unreviewed`를 명시한다. 기존 파일은
덮어쓰지 않고, 보관에 실패하면 원본을 지우지 않는다. 손상된 기록은 그대로
두고 개수를 보고한다. 보관파일은 공개 체크아웃 밖의 지속적으로 보관할
위치에 두며, 같은 연구 도구가 읽는 `zo jev export` 형식이다.
