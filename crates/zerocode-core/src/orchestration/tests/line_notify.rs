//! t-131644 (F1 of the review t-131831): `line-notify` — `zo line add` binds
//! a build line job's end to the pane that puts the job in, before the job
//! runs, so the ledger can tell that end itself when a window restart leaves
//! the line no pane to tell it from. The ledger answers only for a job id, an
//! address the run reads at — a worker of the run, or its chair — or the
//! asking pane's own, and a pane and a run of one known project; the answer is
//! filed under the job's own name, and nothing else is written. A pane no run
//! holds binds in its project's room (`tests/peer_room.rs`).

use super::letter_answers::as_leader_of;
use super::*;

const A: &str = "/Users/dev/a/.git";
const B: &str = "/Users/dev/b/.git";
/// Job ids as `zo line` makes them.
const JOB: &str = "j-1795663698796-00a1";
const OTHER_JOB: &str = "j-1795663698796-00a2";

/// One verb from `pane` of the bench's team, working in `project` — the
/// window's record of the pane's folder, `""` for a pane in none it knows —
/// with the receipt filed as the window files it.
fn from_project(bench: &mut Bench, pane: &str, project: &str, argv: &[&str]) -> Decided {
    bench.clock += 1;
    let actor = bench_actor(&bench.team.id, pane);
    let argv: Vec<String> = argv.iter().map(|word| (*word).to_string()).collect();
    let planned = plan_in_project(
        &mut bench.ledger,
        &mut bench.team,
        &bench.launcher,
        &argv,
        pane,
        bench.clock,
        Some(&actor),
        &crate::orchestration::evidence::ReceiptFiles::default(),
        None,
        Some(project),
    );
    bench.ledger.file_receipt(&planned, bench.clock);
    planned
}

/// `line-notify` for `job`'s end at `to` — in `run` when it names one — as
/// `zo line add` asks it, from `pane` working in `project`.
fn bind(
    bench: &mut Bench,
    pane: &str,
    project: &str,
    job: &str,
    to: &str,
    run: Option<&str>,
) -> Decided {
    let name = format!("zo-line-notify-{job}");
    let mut argv = vec![
        "line-notify",
        "--job",
        job,
        "--to",
        to,
        "--retry-request",
        name.as_str(),
    ];
    if let Some(run) = run {
        argv.extend(["--run", run]);
    }
    from_project(bench, pane, project, &argv)
}

/// A run its leader pane made working in `project` (`""`: in no folder the
/// window knows), and one worker summoned into it: the run, the worker and
/// the worker's pane.
fn a_run_of(bench: &mut Bench, project: &str, name: &str) -> (String, String, String) {
    let made = from_project(
        bench,
        agent_teams::LEADER_PANE,
        project,
        &["run-create", "--name", name, "--retry-request", name],
    );
    assert_eq!(made.reply.exit_code, 0, "{}", made.reply.stderr);
    let made: serde_json::Value = serde_json::from_str(&made.reply.stdout).expect("JSON");
    let run = made["runId"].as_str().expect("a run id").to_string();
    let (worker, pane) = bench.seat("worker-start --agent claude");
    (run, worker, pane)
}

/// A run its leader pane made working in `project`, with no worker in it: the
/// chair's inbox holds only what a test writes there.
fn a_run_alone(bench: &mut Bench, project: &str, name: &str) -> String {
    let made = from_project(
        bench,
        agent_teams::LEADER_PANE,
        project,
        &["run-create", "--name", name, "--retry-request", name],
    );
    assert_eq!(made.reply.exit_code, 0, "{}", made.reply.stderr);
    let made: serde_json::Value = serde_json::from_str(&made.reply.stdout).expect("JSON");
    made["runId"].as_str().expect("a run id").to_string()
}

/// How many letters `run` holds.
fn letters(bench: &Bench, run: &str) -> usize {
    bench.ledger.run(run).expect("the run").messages().len()
}

/// A worker's pane binds its job's end to itself, and the run's leader pane
/// binds another's to the chair, naming the run: each answer is the binding
/// — the job, the address, the run and the pane's project — filed under the
/// job's own name as the answer to `line-notify`, and no letter is written.
#[test]
fn an_end_is_bound_to_a_worker_or_the_chair_of_a_run_of_the_panes_own_project() {
    let mut bench = Bench::new();
    let (run, worker, pane) = a_run_of(&mut bench, A, "lines");
    let before = letters(&bench, &run);
    let to_worker = format!("worker:{worker}");
    let to_chair = format!("run:{run}");

    let bound = bind(&mut bench, &pane, A, JOB, &to_worker, None);
    assert_eq!(
        bound.reply.exit_code, 0,
        "the bind was refused: {}",
        bound.reply.stderr
    );
    let said: serde_json::Value = serde_json::from_str(&bound.reply.stdout).expect("JSON");
    assert_eq!(
        said,
        serde_json::json!({ "job": JOB, "to": to_worker, "run": run, "project": A })
    );
    let chaired = bind(
        &mut bench,
        agent_teams::LEADER_PANE,
        A,
        OTHER_JOB,
        &to_chair,
        Some(&run),
    );
    assert_eq!(
        chaired.reply.exit_code, 0,
        "the bind was refused: {}",
        chaired.reply.stderr
    );
    let said: serde_json::Value = serde_json::from_str(&chaired.reply.stdout).expect("JSON");
    assert_eq!(
        said,
        serde_json::json!({ "job": OTHER_JOB, "to": to_chair, "run": run, "project": A })
    );

    let actor = bench_actor(&bench.team.id, &pane);
    let filed = bench
        .ledger
        .already_served(&actor, &format!("zo-line-notify-{JOB}"))
        .expect("the answer is filed under the job's own name");
    assert_eq!(filed.verb.as_deref(), Some("line-notify"));
    assert_eq!(letters(&bench, &run), before, "a bind wrote a letter");
}

/// The ledger binds no end it could not tell, and files nothing for one: a
/// job that is no job id, a name that is not the job's own, an address no
/// worker or chair of the run reads at, a worker the run does not have, a
/// pane or a run whose project is not known, and a pane of another project.
#[test]
fn the_ledger_binds_no_end_it_could_not_tell_and_files_nothing_for_one() {
    let mut bench = Bench::new();
    let (run, worker, pane) = a_run_of(&mut bench, A, "lines");
    let (unplaced, _, _) = a_run_of(&mut bench, "", "unplaced");
    let to_worker = format!("worker:{worker}");
    let refused = |planned: &Decided, why: &str, what: &str| {
        assert_ne!(planned.reply.exit_code, 0, "{what} was bound");
        assert!(
            planned.reply.stderr.contains(why),
            "{what} was refused for another reason: {}",
            planned.reply.stderr
        );
    };

    let nameless = bind(&mut bench, &pane, A, "x-1", &to_worker, None);
    refused(&nameless, "job id", "a job that is no job id");

    let other_name = from_project(
        &mut bench,
        &pane,
        A,
        &[
            "line-notify",
            "--job",
            JOB,
            "--to",
            &to_worker,
            "--retry-request",
            "my-own-name",
        ],
    );
    refused(
        &other_name,
        &format!("zo-line-notify-{JOB}"),
        "a bind under a name that is not the job's",
    );

    let a_pane = bind(&mut bench, &pane, A, JOB, "pane:team-1/%9", None);
    refused(
        &a_pane,
        "the pane that puts the job in",
        "another pane's address",
    );

    let another_chair = bind(
        &mut bench,
        agent_teams::LEADER_PANE,
        A,
        JOB,
        &format!("run:{unplaced}"),
        Some(&run),
    );
    refused(&another_chair, "another run", "another run's chair");

    let nobody = bind(&mut bench, &pane, A, JOB, "worker:w-404", None);
    refused(&nobody, "unknown worker", "a worker the run does not have");

    let unknown_pane = bind(&mut bench, &pane, "", JOB, &to_worker, None);
    refused(
        &unknown_pane,
        "project",
        "a pane in no folder the window knows",
    );

    let unknown_run = bind(
        &mut bench,
        agent_teams::LEADER_PANE,
        A,
        JOB,
        &format!("run:{unplaced}"),
        Some(&unplaced),
    );
    refused(
        &unknown_run,
        "project",
        "a run whose project is not written down",
    );

    let crossing = bind(&mut bench, &pane, B, JOB, &to_worker, None);
    refused(&crossing, "project", "a pane of another project");

    let actor = bench_actor(&bench.team.id, &pane);
    let leader = bench_actor(&bench.team.id, agent_teams::LEADER_PANE);
    for (who, name) in [
        (&actor, format!("zo-line-notify-{JOB}")),
        (&leader, format!("zo-line-notify-{JOB}")),
        (&actor, "zo-line-notify-x-1".to_string()),
        (&actor, "my-own-name".to_string()),
    ] {
        assert!(
            bench.ledger.already_served(who, &name).is_none(),
            "a refused bind was filed under {name}"
        );
    }
}

/// A pane names itself by an address that goes with its window, and one that
/// chairs a run or works in it reads nothing there. The end it binds to itself
/// is answered at the address it does read, which the next window still knows.
#[test]
fn a_panes_own_address_is_bound_where_that_pane_reads_its_mail() {
    let mut bench = Bench::new();
    let (run, worker, seat) = a_run_of(&mut bench, A, "lines");
    let team = bench.team.id.clone();
    for (pane, job, read_at) in [
        (agent_teams::LEADER_PANE, JOB, format!("run:{run}")),
        (seat.as_str(), OTHER_JOB, format!("worker:{worker}")),
    ] {
        let own = format!("pane:{team}/{pane}");
        let bound = bind(&mut bench, pane, A, job, &own, None);
        assert_eq!(bound.reply.exit_code, 0, "{own}: {}", bound.reply.stderr);
        let said: serde_json::Value = serde_json::from_str(&bound.reply.stdout).expect("JSON");
        assert_eq!(
            said,
            serde_json::json!({ "job": job, "to": read_at, "run": run, "project": A })
        );
    }
}

/// The case of 2026-12-24 13:20: a pane stands in a run it neither chairs nor
/// works in, where it never spoke, and names itself. Both the bind and the end
/// were refused — 「a seat is answerable once it has spoken」 — though that very
/// pane was speaking. The end is bound at its own address there, told there,
/// and its `check` hands it over.
#[test]
fn a_pane_that_only_stands_in_a_run_is_told_the_end_it_bound_to_itself() {
    const BESIDE: &str = "%9";
    let mut bench = Bench::new();
    let run = a_run_alone(&mut bench, A, "lines");
    let own = format!("pane:{}/{BESIDE}", bench.team.id);
    let stands = from_project(
        &mut bench,
        BESIDE,
        A,
        &["run-use", &run, "--retry-request", "stand-here"],
    );
    let stands: serde_json::Value = serde_json::from_str(&stands.reply.stdout).expect("JSON");
    assert_eq!(stands["seated"], false, "the pane took the chair: {stands}");

    let bound = bind(&mut bench, BESIDE, A, JOB, &own, None);
    assert_eq!(bound.reply.exit_code, 0, "{}", bound.reply.stderr);
    let end = the_line_tells_the_end(&mut bench, BESIDE, &run, &own, JOB);
    let read = from_project(&mut bench, BESIDE, A, &["check"]);
    assert_eq!(read.reply.exit_code, 0, "{}", read.reply.stderr);
    let read: serde_json::Value = serde_json::from_str(&read.reply.stdout).expect("JSON");
    assert_eq!(handed_over(&read), [end], "{read}");
}

/// The job the coordinator of run-193637 put in on 2026-12-19 and bound to its
/// own run: `zo line add --notify run:<its run>`.
const CHAIR_JOB: &str = "j-1797653821913-199a";

/// A job's end told as `zo line` tells it (its `send_args`): `to`, in `run`,
/// with the end's own name as the retry name and the subject — sent from `pane`
/// by the job's waiter, which keeps the environment of the pane that put the
/// job in. Answers the letter's id.
fn the_line_tells_the_end(bench: &mut Bench, pane: &str, run: &str, to: &str, job: &str) -> String {
    let name = format!("zo-line-{job}");
    let body = format!("zo line {job}: 26 release checks — passed (rc 0, 3569s)");
    let planned = bench.at_argv(
        pane,
        [
            "send",
            "--to",
            to,
            "--type",
            "status",
            "--body",
            body.as_str(),
            "--retry-request",
            name.as_str(),
            "--subject",
            name.as_str(),
            "--run",
            run,
        ]
        .map(str::to_string)
        .to_vec(),
    );
    assert_eq!(planned.reply.exit_code, 0, "{}", planned.reply.stderr);
    let said: serde_json::Value = serde_json::from_str(&planned.reply.stdout).expect("JSON");
    said["messageId"]
        .as_str()
        .expect("a message id")
        .to_string()
}

/// The ids of the letters one `check` handed over.
fn handed_over(read: &serde_json::Value) -> Vec<String> {
    read["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["messageId"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The case of run-193637, as the real ledger kept it. The coordinator's pane
/// binds a job's end to its own run, the job ends, and its waiter tells the end
/// as that pane. The window never pointed the pane at the letter and a plain
/// `check` returned nothing for it, though the letter stood in the run's inbox
/// until a restart gave the chair another seat — a passed 26-recipe release
/// gate was read 71 minutes late. The end is the line's word, not the pane's
/// own: the pane's pointer counts it, its `check` hands it over once, and the
/// seat that sits the chair after a restart reads it as well.
#[test]
fn a_coordinator_is_pointed_at_and_handed_the_end_of_a_job_it_bound_to_its_run() {
    let mut bench = Bench::new();
    let run = a_run_alone(&mut bench, A, "lines");
    let chair = format!("run:{run}");
    let seat = format!("{}/{}", bench.team.id, agent_teams::LEADER_PANE);
    let leader = agent_teams::LEADER_PANE;

    let bound = bind(&mut bench, leader, A, CHAIR_JOB, &chair, Some(&run));
    assert_eq!(bound.reply.exit_code, 0, "{}", bound.reply.stderr);
    let end = the_line_tells_the_end(&mut bench, leader, &run, &chair, CHAIR_JOB);

    let held = bench.ledger.run(&run).expect("the run");
    let filed = held.message(&end).expect("the end is filed");
    assert_eq!(
        (
            filed.from.as_str(),
            filed.to.as_str(),
            filed.subject.as_str()
        ),
        (
            chair.as_str(),
            chair.as_str(),
            format!("zo-line-{CHAIR_JOB}").as_str()
        ),
        "the end is not the letter the real ledger holds: the chair's own, to its own run"
    );
    assert_eq!(
        held.pointer_wanted(&chair, Some(&seat)),
        Some(1),
        "the window's notice did not count the end for the pane that bound it"
    );
    assert_eq!(held.unread_wanted(&chair, Some(&seat)), Some(1));
    assert_eq!(
        held.pointer_wanted(&chair, Some("team-2/%1")),
        Some(1),
        "the seat that sits the chair after a restart was not handed the end"
    );

    let read = bench.json("check");
    assert_eq!(
        handed_over(&read),
        std::slice::from_ref(&end),
        "plain check: {read}"
    );
    let batch = read["deliveryId"].as_str().expect("a batch").to_string();
    bench.json(&format!("check --ack {batch} --peek"));
    assert_eq!(
        bench.json("check")["count"],
        0,
        "the end came back after its ack"
    );
    let held = bench.ledger.run(&run).expect("the run");
    assert_eq!(held.pointer_wanted(&chair, Some(&seat)), None);
    assert_eq!(held.unread_wanted(&chair, Some(&seat)), None);
}

/// Telling the end again under its retry name — the waiter retries — is the
/// same letter, handed over once.
#[test]
fn an_end_told_again_under_its_retry_name_is_one_letter_for_the_chair() {
    let mut bench = Bench::new();
    let run = a_run_alone(&mut bench, A, "lines-retried");
    let chair = format!("run:{run}");
    let leader = agent_teams::LEADER_PANE;
    let bound = bind(&mut bench, leader, A, CHAIR_JOB, &chair, Some(&run));
    assert_eq!(bound.reply.exit_code, 0, "{}", bound.reply.stderr);

    let end = the_line_tells_the_end(&mut bench, leader, &run, &chair, CHAIR_JOB);
    let written = letters(&bench, &run);
    let again = the_line_tells_the_end(&mut bench, leader, &run, &chair, CHAIR_JOB);

    assert_eq!(again, end, "the retried end was filed as a second letter");
    assert_eq!(letters(&bench, &run), written);
    assert_eq!(handed_over(&bench.json("check")), [end]);
}

/// What a pane really writes to its own run is still no news to it. A word the
/// coordinator sends to `run:<its run>` is held back from its own `check` and
/// pointer, and read by the seat beside it — and so is one that only wears the
/// end's name: no end of that job was bound, or the job's end was bound to
/// another address.
#[test]
fn a_coordinators_own_words_to_its_run_are_still_held_back_from_it() {
    let mut bench = Bench::new();
    let (run, worker, _) = a_run_of(&mut bench, A, "lines-own");
    let chair = format!("run:{run}");
    let seat = format!("{}/{}", bench.team.id, agent_teams::LEADER_PANE);
    let beside = "team-2/%1";
    let leader = agent_teams::LEADER_PANE;
    let waiting = |bench: &Bench| {
        bench
            .ledger
            .run(&run)
            .expect("the run")
            .pointer_wanted(&chair, Some(beside))
            .unwrap_or(0)
    };
    let before = waiting(&bench);

    // Never bound: the name alone makes no job's end.
    let unbound = the_line_tells_the_end(&mut bench, leader, &run, &chair, CHAIR_JOB);
    // Bound, but to another address than the one the letter is sent to.
    let elsewhere = bind(
        &mut bench,
        leader,
        A,
        OTHER_JOB,
        &format!("worker:{worker}"),
        Some(&run),
    );
    assert_eq!(elsewhere.reply.exit_code, 0, "{}", elsewhere.reply.stderr);
    let misdirected = the_line_tells_the_end(&mut bench, leader, &run, &chair, OTHER_JOB);
    // No name at all: a note.
    let note = bench.json("send --type status --body a-handover-note")["messageId"]
        .as_str()
        .expect("a message id")
        .to_string();

    let held = bench.ledger.run(&run).expect("the run");
    for id in [&unbound, &misdirected, &note] {
        assert_eq!(
            held.message(id).expect("filed").from,
            chair,
            "{id} is not the coordinator's own letter"
        );
    }
    assert_eq!(
        held.pointer_wanted(&chair, Some(&seat)),
        None,
        "the coordinator was pointed at its own words"
    );
    assert_eq!(
        waiting(&bench),
        before + 3,
        "the seat beside the coordinator was not handed its words"
    );
    assert_eq!(
        bench.json("check")["count"],
        0,
        "the coordinator was handed its own words"
    );
}

/// The road that delivered all four ends of run-193637 at once, kept: a window
/// restart vacates the chair, the coordinator sits it again in a new pane, and
/// that seat is handed what the old one never read — the end as the line tells
/// it now, and an end filed before this fix, as the real ledger held it: the
/// old seat's own letter to its own run. The old seat is still not handed the
/// letter it wrote, so the rule for a pane's own words did not move.
#[test]
fn a_restart_hands_the_seat_that_sits_the_chair_the_ends_the_old_seat_never_read() {
    let mut bench = Bench::new();
    let run = a_run_alone(&mut bench, A, "lines-restarted");
    let chair = format!("run:{run}");
    let leader = agent_teams::LEADER_PANE;
    let old = format!("{}/{leader}", bench.team.id);
    let bound = bind(&mut bench, leader, A, CHAIR_JOB, &chair, Some(&run));
    assert_eq!(bound.reply.exit_code, 0, "{}", bound.reply.stderr);
    let end = the_line_tells_the_end(&mut bench, leader, &run, &chair, CHAIR_JOB);
    bench.clock += 1;
    let signed = bench
        .ledger
        .post_acting(
            &run,
            Draft {
                from: chair.clone(),
                to: chair.clone(),
                kind: MessageKind::Status,
                body: format!("zo line {OTHER_JOB}: gate — passed (rc 0, 278s)").into(),
                subject: format!("zo-line-{OTHER_JOB}").into(),
                priority: Priority::Normal,
                payload: "".into(),
                thread: None,
                task: None,
                dispatch: None,
            },
            &old,
            &run,
            bench.clock,
        )
        .expect("an end signed with the seat, as the ledger held them before");
    let held = bench.ledger.run(&run).expect("the run");
    assert_eq!(
        held.pointer_wanted(&chair, Some(&old)),
        Some(1),
        "the old seat was pointed at the letter it signed, or not at the end"
    );

    let at = bench.clock;
    bench
        .ledger
        .runs
        .iter_mut()
        .find(|held| held.id == run)
        .and_then(|held| held.coordinator.as_mut())
        .expect("the chair")
        .vacated_ms = Some(at);
    let mut restarted = Team::new("team-restarted", "restarted", 70);
    let sat = as_leader_of(&mut bench, &mut restarted, &["run-use", &run]);
    assert_eq!(sat["seated"], true, "{sat}");
    let read = as_leader_of(&mut bench, &mut restarted, &["check"]);

    let handed = handed_over(&read);
    for (id, what) in [
        (&end, "the end as the line tells it"),
        (&signed, "an end signed before the fix"),
    ] {
        assert!(
            handed.contains(id),
            "the new seat was not handed {what}: {read}"
        );
    }
}
