use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use zerocode_core::agent_teams::{Direction, LEADER_PANE};
use zerocode_hookd::TeamAnswer;

use super::{
    Host, SharedWindow, TEST_CAPABILITY, clock, run, seat_a_team, test_actor, the_window, words,
};
use crate::agent_teams::{WorkerHostPlacement, forget_term, take_worker_host_ask};
use crate::conversation_wake::PANE_LAUNCHES;

thread_local! {
    static BEFORE_PLAN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(in crate::orchestration) fn before_summon_plan() {
    let callback = BEFORE_PLAN.with(|held| held.borrow_mut().take());
    if let Some(callback) = callback {
        callback();
    }
}

struct Window {
    _window: SharedWindow,
    _folders: tempfile::TempDir,
    team: String,
    other: String,
    leader: u32,
    neighbour: u32,
    child: u32,
    main: PathBuf,
    linked: PathBuf,
    host: CheckoutHost,
}

struct CheckoutHost {
    leader: u32,
    neighbour: u32,
    child: u32,
    reported: PathBuf,
    destination: Mutex<PathBuf>,
    neighbour_folder: Mutex<Option<PathBuf>>,
    neighbour_live: Arc<AtomicBool>,
    neighbour_reads: AtomicUsize,
    before_launch: Mutex<Option<LaunchChange>>,
    opened: Mutex<Vec<PathBuf>>,
}

enum LaunchChange {
    OpenNeighbour,
    MoveDestination(PathBuf),
}

impl Window {
    fn new(reported_linked: bool) -> Self {
        Self::with_folders(reported_linked, tempfile::tempdir().unwrap())
    }

    fn with_folders(reported_linked: bool, folders: tempfile::TempDir) -> Self {
        static TERM: AtomicU32 = AtomicU32::new(146_410);
        let window = the_window();
        let leader = TERM.fetch_add(3, Ordering::Relaxed);
        let neighbour = leader + 1;
        let child = leader + 2;
        let team = format!("checkout-team-{leader}");
        let other = format!("checkout-team-{neighbour}");
        let main = folders.path().join("Project");
        let linked = folders.path().join("Linked");
        let git = main.join(".git/worktrees/linked");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::create_dir(&linked).unwrap();
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        std::fs::write(git.join("commondir"), "../..\n").unwrap();
        seat_a_team(&team, leader);
        let host = CheckoutHost {
            leader,
            neighbour,
            child,
            reported: if reported_linked {
                linked.clone()
            } else {
                main.clone()
            },
            destination: Mutex::new(main.clone()),
            neighbour_folder: Mutex::new(Some(main.clone())),
            neighbour_live: Arc::new(AtomicBool::new(false)),
            neighbour_reads: AtomicUsize::new(0),
            before_launch: Mutex::new(None),
            opened: Mutex::new(Vec::new()),
        };
        let fixture = Self {
            _window: window,
            _folders: folders,
            team,
            other,
            leader,
            neighbour,
            child,
            main,
            linked,
            host,
        };
        assert_ok(&fixture.request("run-create --name checkout-observation"));
        fixture
    }

    fn request(&self, command: &str) -> TeamAnswer {
        speak(self.team.as_str(), &self.host, &words(command))
    }

    fn team_neighbour(&self) {
        seat_a_team(&self.other, self.neighbour);
        self.host.neighbour_live.store(true, Ordering::Release);
    }

    fn assert_no_split(&self) {
        assert!(
            self.host.opened.lock().unwrap().is_empty(),
            "the window split a pane"
        );
        let reply = self.request("worker-list");
        assert_ok(&reply);
        let value: serde_json::Value = serde_json::from_str(&reply.stdout).unwrap();
        assert_eq!(value["workers"], serde_json::json!([]));
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        for term in [self.leader, self.neighbour, self.child] {
            PANE_LAUNCHES.gone(term);
            forget_term(term);
        }
    }
}

impl Host for CheckoutHost {
    fn worktree_of(&self, term: u32) -> Option<PathBuf> {
        if term == self.leader {
            Some(self.reported.clone())
        } else if term == self.neighbour {
            self.neighbour_reads.fetch_add(1, Ordering::Relaxed);
            self.neighbour_folder.lock().unwrap().clone()
        } else if term == self.child {
            self.opened.lock().unwrap().last().cloned()
        } else {
            None
        }
    }

    fn worker_destination(&self, _leader: u32) -> Option<PathBuf> {
        Some(self.destination.lock().unwrap().clone())
    }

    fn agent_pane_terms(&self) -> Vec<u32> {
        if self.pane_exists(self.neighbour) {
            vec![self.neighbour]
        } else {
            Vec::new()
        }
    }

    fn pane_exists(&self, term: u32) -> bool {
        term == self.leader
            || (term == self.neighbour && self.neighbour_live.load(Ordering::Acquire))
            || (term == self.child && !self.opened.lock().unwrap().is_empty())
    }

    fn agent_of(&self, term: u32) -> Option<String> {
        if !self.pane_exists(term) {
            return None;
        }
        Some(
            if term == self.neighbour {
                "codex"
            } else {
                "claude"
            }
            .to_string(),
        )
    }

    fn prepare_launch(&self, _command: &str) -> Option<crate::hooks::PreparedLaunch> {
        match self.before_launch.lock().unwrap().take() {
            Some(LaunchChange::OpenNeighbour) => self.neighbour_live.store(true, Ordering::Release),
            Some(LaunchChange::MoveDestination(path)) => *self.destination.lock().unwrap() = path,
            None => {}
        }
        None
    }

    fn split(
        &self,
        _team: &str,
        leader: u32,
        _from: u32,
        _pane: &str,
        _direction: Direction,
        _command: &str,
        token: &str,
    ) -> Option<u32> {
        let ask = take_worker_host_ask(token).expect("a worker's placement");
        let destination = match ask.placement {
            WorkerHostPlacement::Existing(path) => PathBuf::from(path),
            WorkerHostPlacement::Inherited | WorkerHostPlacement::New(_) => ask
                .leader_checkout
                .unwrap_or_else(|| self.worker_destination(leader).unwrap()),
        };
        self.opened.lock().unwrap().push(destination);
        Some(self.child)
    }

    fn actor_for(&self, term: u32) -> Option<String> {
        Some(test_actor(term))
    }

    fn send(&self, _term: u32, _text: &str) -> bool {
        true
    }

    fn capture(&self, _term: u32) -> Option<String> {
        Some(String::new())
    }

    fn focus(&self, _term: u32) -> bool {
        true
    }

    fn close(&self, _term: u32) {}
}

fn speak(team: &str, host: &CheckoutHost, argv: &[String]) -> TeamAnswer {
    run(
        host,
        Vec::new(),
        team,
        LEADER_PANE,
        TEST_CAPABILITY,
        argv,
        clock(),
    )
}

fn assert_ok(answer: &TeamAnswer) {
    assert_eq!(
        answer.exit_code, 0,
        "expected the window to open the pane: {}",
        answer.stderr
    );
}

fn assert_occupied(answer: &TeamAnswer) {
    assert_eq!(
        answer.exit_code, 1,
        "expected the window to refuse sharing: {}",
        answer.stdout
    );
    assert!(
        answer.stderr.contains("--shared") && answer.stderr.contains("codex"),
        "{}",
        answer.stderr
    );
}

#[test]
fn a_teamless_agent_in_the_leaders_checkout_is_named() {
    let window = Window::new(false);
    assert!(crate::agent_teams::teams().get(&window.other).is_none());
    window.host.neighbour_live.store(true, Ordering::Release);
    PANE_LAUNCHES
        .opening(window.neighbour, Some("codex"), &window.main)
        .opened();

    let reply = window.request("worker-start --agent claude");
    assert_occupied(&reply);
    assert!(
        reply
            .stderr
            .contains(&format!("terminal {}", window.neighbour)),
        "{}",
        reply.stderr
    );
    PANE_LAUNCHES.gone(window.neighbour);
    assert_occupied(&window.request("worker-start --agent claude"));
    window.assert_no_split();
}

#[test]
fn a_live_team_panes_launch_folder_supplies_an_unreadable_folder() {
    let window = Window::new(false);
    window.team_neighbour();
    *window.host.neighbour_folder.lock().unwrap() = None;
    PANE_LAUNCHES
        .opening(window.neighbour, Some("codex"), &window.main)
        .opened();

    let reply = window.request("worker-start --agent claude");
    assert_occupied(&reply);
    let seat = format!("{}/{LEADER_PANE}", window.other);
    assert!(
        reply.stderr.contains(&seat) && reply.stderr.contains("1 other agent"),
        "{}",
        reply.stderr
    );
    window.assert_no_split();
}

#[test]
fn a_default_summon_checks_the_resolved_destination() {
    let window = Window::new(true);
    window.team_neighbour();

    let reply = window.request("worker-start --agent claude");
    assert_occupied(&reply);
    assert!(
        reply.stderr.contains(&window.main.display().to_string()),
        "{}",
        reply.stderr
    );
    window.assert_no_split();
}

#[test]
fn the_split_uses_the_destination_the_window_checked() {
    let window = Window::new(true);
    *window.host.before_launch.lock().unwrap() =
        Some(LaunchChange::MoveDestination(window.linked.clone()));

    assert_ok(&window.request("worker-start --agent claude"));
    assert_eq!(
        window.host.opened.lock().unwrap().as_slice(),
        std::slice::from_ref(&window.main),
        "the destination changed between the check and the split"
    );
}

#[test]
fn a_checkout_with_an_agent_still_starting_is_occupied() {
    let window = Window::new(false);
    let starting = PANE_LAUNCHES.opening(window.neighbour, Some("codex"), &window.main);

    let reply = window.request("worker-start --agent claude");
    assert_occupied(&reply);
    window.assert_no_split();

    drop(starting);
    assert_ok(&window.request("worker-start --agent claude"));
}

#[test]
fn a_pane_that_opens_after_the_plan_blocks_the_split() {
    let window = Window::new(false);
    seat_a_team(&window.other, window.neighbour);
    *window.host.before_launch.lock().unwrap() = Some(LaunchChange::OpenNeighbour);

    let reply = window.request("worker-start --agent claude");
    assert_occupied(&reply);
    window.assert_no_split();
}

#[test]
fn a_delegate_refused_at_the_split_leaves_no_task_or_letter() {
    let window = Window::new(false);
    seat_a_team(&window.other, window.neighbour);
    *window.host.before_launch.lock().unwrap() = Some(LaunchChange::OpenNeighbour);

    assert_occupied(&window.request("delegate --agent claude --spec inspect"));
    window.assert_no_split();
    let current: serde_json::Value =
        serde_json::from_str(&window.request("run-current").stdout).unwrap();
    let run = current["runId"].as_str().unwrap();
    let remaining = super::super::with_ledger_seats(|ledger, _| {
        let run = ledger.run(run).unwrap();
        (run.tasks.len(), run.dispatches.len(), run.messages().len())
    });
    assert_eq!(
        remaining,
        Some((0, 0, 0)),
        "a refused delegate left ledger rows"
    );
}

#[test]
fn a_pane_that_closes_after_the_look_does_not_block_the_summon() {
    let window = Window::new(false);
    window.team_neighbour();
    let neighbour = window.neighbour;
    let live = Arc::clone(&window.host.neighbour_live);
    BEFORE_PLAN.with(|held| {
        *held.borrow_mut() = Some(Box::new(move || {
            live.store(false, Ordering::Release);
            forget_term(neighbour);
        }));
    });

    assert_ok(&window.request("worker-start --agent claude"));
}

#[test]
fn equals_retry_names_keep_the_checkout_check_for_worker_start_and_delegate() {
    retry_spellings_are_checked("--retry-request=checkout-equals-ask");
}

#[test]
fn repeated_retry_names_keep_the_checkout_check_for_worker_start_and_delegate() {
    retry_spellings_are_checked("--retry-request checkout-first --retry-request checkout-last");
}

fn retry_spellings_are_checked(options: &str) {
    let outcomes = [
        "worker-start --agent claude",
        "delegate --agent claude --spec read",
    ]
    .map(|command| {
        let window = Window::new(false);
        window.team_neighbour();
        let reply = window.request(&format!("{command} {options}-{}", window.leader));
        let roster = window.request("worker-list");
        (
            reply,
            serde_json::from_str::<serde_json::Value>(&roster.stdout).unwrap()["workers"].clone(),
        )
    });
    assert!(
        outcomes
            .iter()
            .all(|(reply, rows)| reply.exit_code == 1 && rows == &serde_json::json!([])),
        "expected worker-start and delegate to refuse sharing: {outcomes:?}"
    );
    for (reply, _) in outcomes {
        assert_occupied(&reply);
    }
}

#[test]
fn overlapping_requests_keep_each_checkout_observation() {
    let window = Window::new(false);
    window.team_neighbour();
    let team = window.team.as_str();
    let host = &window.host;
    let argv = words("worker-start --agent claude --retry-request checkout-observations-overlap");
    let (observed, observation) = mpsc::sync_channel(0);
    let (resume, resumed) = mpsc::sync_channel(0);

    let (first, second) = std::thread::scope(|scope| {
        let argv = &argv;
        let pending = scope.spawn(move || {
            BEFORE_PLAN.with(|held| {
                *held.borrow_mut() = Some(Box::new(move || {
                    observed.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                }));
            });
            speak(team, host, argv)
        });
        observation.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = speak(team, host, argv);
        resume.send(()).unwrap();
        (pending.join().unwrap(), second)
    });

    assert_occupied(&second);
    assert_occupied(&first);
    window.assert_no_split();
}

#[test]
fn explicit_placements_do_not_read_neighbour_folders() {
    for placement in [
        "--shared",
        "--worktree",
        "--inherit-checkout",
        "--on remote",
    ] {
        let window = Window::new(false);
        window.team_neighbour();

        let reply = window.request(&format!("worker-start --agent claude {placement}"));
        assert_eq!(
            window.host.neighbour_reads.load(Ordering::Relaxed),
            0,
            "{placement} read a neighbour's folder"
        );
        assert_eq!(
            reply.exit_code,
            i32::from(matches!(placement, "--inherit-checkout" | "--on remote")),
            "{}",
            reply.stderr
        );
    }
}

#[test]
fn the_shared_review_example_supplies_placement_and_names_the_source() {
    for guide in [
        include_str!("../../../../../AGENTS.md"),
        include_str!("../../../../../skills/orchestration/SKILL.md"),
    ] {
        assert!(
            guide.lines().any(|line| line.contains("worker-start")
                && line.contains("--shared")
                && line.contains("--prompt-file")),
            "the review example omits its placement"
        );
        assert!(
            guide.contains("commit or path"),
            "the review example omits its source"
        );
    }
}

#[test]
fn shared_placement_guides_name_the_team_leaders_checkout() {
    for guide in [
        include_str!("../../../../../AGENTS.md"),
        include_str!("../../../../../skills/orchestration/workers.md"),
    ] {
        assert!(
            guide.contains("team leader's checkout"),
            "the guide names the wrong checkout"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_subfolder_is_in_the_same_checkout() {
    let window = Window::new(false);
    window.team_neighbour();
    let inside = window.main.join("inside");
    std::fs::create_dir(&inside).unwrap();
    let alias = window._folders.path().join("alias");
    std::os::unix::fs::symlink(inside, &alias).unwrap();
    *window.host.neighbour_folder.lock().unwrap() = Some(alias);
    assert_occupied(&window.request("worker-start --agent claude"));
}

#[test]
fn a_failed_folder_lookup_uses_the_live_agents_launch_folder() {
    let window = Window::new(false);
    window.team_neighbour();
    let unavailable = window._folders.path().join("removed");
    assert!(unavailable.canonicalize().is_err());
    *window.host.neighbour_folder.lock().unwrap() = Some(unavailable);
    PANE_LAUNCHES
        .opening(window.neighbour, Some("codex"), &window.main)
        .opened();
    assert_occupied(&window.request("worker-start --agent claude"));
}

#[cfg(windows)]
#[test]
fn windows_case_aliases_and_junctions_are_the_same_checkout() {
    let window = Window::new(false);
    window.team_neighbour();
    let case_alias = window._folders.path().join("pROJECT");
    assert!(
        case_alias.is_dir(),
        "the temp root needs a case-insensitive checkout"
    );

    let junction = window._folders.path().join("junction");
    let status = crate::proc::quiet_command("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&window.main)
        .status()
        .unwrap();
    assert!(status.success(), "the test could not create a junction");
    for alias in [case_alias, junction] {
        assert!(alias.is_dir());
        *window.host.neighbour_folder.lock().unwrap() = Some(alias);
        assert_occupied(&window.request("worker-start --agent claude"));
    }
}

#[cfg(windows)]
#[test]
fn windows_case_sensitive_checkouts_are_distinct() {
    let folders = tempfile::tempdir().unwrap();
    let output = crate::proc::quiet_command("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(folders.path())
        .arg("enable")
        .output()
        .unwrap();
    if !output.status.success() {
        eprintln!("Windows did not enable case sensitivity in the test directory: {output:?}");
        return;
    }
    let window = Window::with_folders(false, folders);
    window.team_neighbour();
    let other = window._folders.path().join("project");
    assert!(!other.exists(), "the test directory still folds names");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    *window.host.neighbour_folder.lock().unwrap() = Some(other);
    assert_ok(&window.request("worker-start --agent claude"));
}
