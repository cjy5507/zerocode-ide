use super::*;
use task_cost::{JevTally, SessionAttribution, SessionBook, TaskCost};

fn reported() -> (Bench, String, String) {
    reported_with(
        "{\"ok\":true,\"head\":\"abc1234\",\"verified\":true,\"merged\":true,\"completed_ms\":1}",
    )
}

fn reported_with(body: &str) -> (Bench, String, String) {
    let mut bench = Bench::new();
    bench.json("run-create --name completion");
    let task = bench.json("task-create --spec work")["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, pane) = bench.seat(&format!("worker-start --agent claude --task {task}"));
    let dispatch = bench.ledger.runs()[0].dispatches[0].id.clone();
    bench.clock = 2_000;
    bench.json_at(&pane, &format!("send --type worker_done --body {body}"));
    (bench, task, dispatch)
}

fn accept(bench: &mut Bench, task: &str, dispatch: &str, source: &str) {
    bench.json(&format!(
        "task-update --task {task} --result {{\"verified\":true,\"merged\":true}} --attempt {dispatch} --source {source}"
    ));
}

fn cost(ledger: &Ledger, task: &str) -> TaskCost {
    task_cost::task_cost(
        &ledger.runs()[0],
        task,
        &SessionBook::default(),
        JevTally::default(),
        &SessionAttribution::new(ledger.runs()),
    )
}

#[test]
fn completion_waits_for_independent_acceptance_and_survives_rebuild() {
    let (mut bench, task, dispatch) = reported();
    let started = bench.ledger.runs()[0].dispatches[0].started_ms;
    assert_eq!(cost(&bench.ledger, &task).wall_ms, Some(2_001 - started));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 3_000;
    bench.json(&format!(
        "task-update --task {task} --result {{\"verified\":true}} --attempt {dispatch} --source abc1234"
    ));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 9_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    let rebuilt = Ledger::rebuild(bench.ledger.export()).unwrap();
    for ledger in [&bench.ledger, &rebuilt] {
        let total = cost(ledger, &task);
        assert_eq!(total.wall_ms, Some(2_001 - started));
        assert_eq!(total.completion_wall_ms, Some(9_001 - started));
        let run = &ledger.runs()[0];
        let outcome = crate::summon_difficulty::outcomes::observe(
            run,
            &run.dispatches[0],
            &total.generation,
            &total,
        )
        .unwrap();
        assert_eq!(outcome.task_wall_ms, total.completion_wall_ms);
        assert_eq!(outcome.first_attempt_success, Some(true));
    }
}

/// Most verified work merges nothing — an audit, a review, a design. It counts
/// as a pass once the coordinator says so, not only where it fails: a short
/// one whose report is its words alone, too. Passed or not, its time runs to
/// the moment the coordinator said so.
#[test]
fn a_verified_work_with_nothing_to_merge_passed_its_first_attempt() {
    for (body, before, after) in [
        ("{\"ok\":true,\"head\":\"abc1234\"}", None, true),
        ("{\"ok\":true,\"summary\":\"nothing-found\"}", None, true),
        (
            "{\"ok\":false,\"summary\":\"stopped-short\"}",
            Some(false),
            false,
        ),
    ] {
        let (mut bench, task, dispatch) = reported_with(body);
        let report = bench.ledger.runs()[0]
            .messages()
            .iter()
            .rfind(|one| one.kind == MessageKind::WorkerDone)
            .unwrap()
            .id
            .clone();
        let source = if body.contains("head") {
            "abc1234"
        } else {
            &report
        };
        let started = bench.ledger.runs()[0].dispatches[0].started_ms;
        bench.clock = 9_000;
        for (review, passed, wall) in [
            ("{\"verified\":true}", before, None),
            (
                "{\"verified\":true,\"nothingToLand\":true}",
                Some(after),
                Some(9_001 - started),
            ),
        ] {
            bench.json(&format!(
                "task-update --task {task} --result {review} --attempt {dispatch} --source {source}"
            ));
            let total = cost(&bench.ledger, &task);
            let run = &bench.ledger.runs()[0];
            let outcome = crate::summon_difficulty::outcomes::observe(
                run,
                &run.dispatches[0],
                &total.generation,
                &total,
            )
            .unwrap();
            assert_eq!(outcome.first_attempt_success, passed, "{body} {review}");
            assert_eq!(outcome.task_wall_ms, wall, "{body} {review}");
        }
    }
}

#[test]
fn later_deployment_keeps_completion_time_but_a_retracted_review_revokes_it() {
    let (mut bench, task, dispatch) = reported();
    bench.clock = 9_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    let accepted = cost(&bench.ledger, &task).completion_wall_ms;
    bench.clock = 20_000;
    bench.json(&format!(
        "task-update --task {task} --result {{\"verified\":true,\"merged\":true,\"deployed\":true}} --attempt {dispatch} --source abc1234"
    ));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, accepted);
    bench.json(&format!(
        "task-update --task {task} --result {{\"verified\":false,\"merged\":true}} --attempt {dispatch} --source abc1234"
    ));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 30_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    let started = bench.ledger.runs()[0].dispatches[0].started_ms;
    assert_eq!(
        cost(&bench.ledger, &task).completion_wall_ms,
        Some(30_001 - started)
    );
}

/// A landing `task-backfill` wrote is stamped at the backfill's own moment — the hand-in and the
/// review share it — so a time measured from it reads near zero and would pull the "hand-in to
/// main" average down (review t-79586 P3-4). It is left out of the measure, not zeroed: the ledger
/// still says when the record was written.
#[test]
fn a_backfilled_landing_is_left_out_of_the_completion_time() {
    let (mut bench, task, dispatch) = reported();
    bench.clock = 9_000;
    bench.json(&format!(
        "task-update --task {task} --result \
         {{\"verified\":true,\"merged\":true,\"backfill\":{{\"by\":\"task-backfill\"}}}} \
         --attempt {dispatch} --source abc1234"
    ));
    let wrote_at = bench.clock;
    let run = &bench.ledger.runs()[0];
    assert_eq!(
        run.completion_ms(run.task(&task).expect("the task")),
        Some(wrote_at),
        "the ledger still says when the record was written"
    );
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
}

#[test]
fn another_attempt_inherits_no_completion_and_its_waits_count_in_the_new_one() {
    let (mut bench, task, dispatch) = reported();
    bench.clock = 9_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    bench.json(&format!("task-update --task {task} --status ready"));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 20_000;
    let (_, pane) = bench.seat(&format!("worker-start --agent codex --task {task}"));
    let next = bench.ledger.runs()[0].dispatches[1].id.clone();
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 25_000;
    bench.json_at(
        &pane,
        "send --type worker_done --body {\"ok\":true,\"head\":\"def5678\"}",
    );
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 30_000;
    accept(&mut bench, &task, &next, "def5678");
    let started = bench.ledger.runs()[0].dispatches[0].started_ms;
    assert_eq!(
        cost(&bench.ledger, &task).completion_wall_ms,
        Some(30_001 - started)
    );
}

#[test]
fn a_changed_hand_in_revokes_the_clock_even_on_the_same_attempt() {
    let (mut bench, task, dispatch) = reported();
    bench.clock = 9_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    let run_id = bench.ledger.runs()[0].id.clone();
    bench.ledger.run_mut(&run_id).unwrap().dispatches[0].source = Some("def5678".into());
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 20_000;
    accept(&mut bench, &task, &dispatch, "def5678");
    let started = bench.ledger.runs()[0].dispatches[0].started_ms;
    assert_eq!(
        cost(&bench.ledger, &task).completion_wall_ms,
        Some(20_001 - started)
    );
}

#[test]
fn old_reviews_and_a_clock_before_the_work_ended_never_invent_completion_time() {
    let (mut bench, task, dispatch) = reported();
    bench.clock = 100;
    accept(&mut bench, &task, &dispatch, "abc1234");
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    bench.clock = 9_000;
    accept(&mut bench, &task, &dispatch, "abc1234");
    let mut saved = serde_json::to_value(bench.ledger.export()).unwrap();
    saved["tasks"][0]["result_author"]
        .as_object_mut()
        .unwrap()
        .remove("completed_ms");
    let old = Ledger::rebuild(serde_json::from_value(saved).unwrap()).unwrap();
    let run = &old.runs()[0];
    assert!(run.review_of(run.task(&task).unwrap()).verified);
    let total = cost(&old, &task);
    assert_eq!(total.completion_wall_ms, None);
    assert_eq!(
        crate::summon_difficulty::outcomes::observe(
            run,
            &run.dispatches[0],
            &total.generation,
            &total
        )
        .unwrap()
        .task_wall_ms,
        None
    );
    bench.ledger = old;
    bench.clock = 20_000;
    bench.json(&format!("task-update --task {task} --status completed"));
    assert_eq!(cost(&bench.ledger, &task).completion_wall_ms, None);
    accept(&mut bench, &task, &dispatch, "abc1234");
    assert!(cost(&bench.ledger, &task).completion_wall_ms.is_some());
}
