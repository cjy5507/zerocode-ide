//! A batch or a recipe owns the apps it walks, and only those.
//!
//! A sequence holding the whole window made every other agent wait or fail while
//! it ran, whatever app they worked in. Numbers now outlive a look and stand for
//! one element, so another app's act cannot disturb a sequence: only acts in the
//! same app are held back. A request waits its turn instead of being refused, up
//! to a bound. Looks, passive sensors and the emergency stop never wait.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use zerocode_core::computer_recipe::{RecipeTool, recipe_fill, recipe_lines};
use zerocode_core::computer_use::{
    ComputerCommand, ComputerMethod, batch_steps, parallel_steps, parse_command,
};

use super::ComputerUseError;

/// What acts with no app share: the shared pointer and keyboard.
const DESKTOP: &str = "desktop";
/// How long a request waits for a sequence in its app before it is told so.
pub const TURN_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
pub struct SequenceGate {
    gates: Arc<Mutex<HashMap<String, Arc<RwLock<()>>>>>,
}

#[derive(Debug, Default)]
pub struct SequenceLease {
    _shared: Vec<OwnedRwLockReadGuard<()>>,
    /// A sequence's apps, each held until its last step or group in it
    /// ([`SequenceLease::release`], B4 2026-11-09): taken all at once, in one
    /// order, as before — so two batches cannot hold each other up — and let go
    /// one by one as the sequence is done with each.
    by_app: HashMap<String, OwnedRwLockWriteGuard<()>>,
    /// How long the request waited for its turn, and in which place it waited
    /// longest — what its answer says when the wait was one a person would
    /// notice ([`QUEUE_NOTE_FROM`]).
    pub waited: Duration,
    pub waited_for: Option<String>,
}

/// How long a wait for a turn must be before the answer says it: shorter is
/// the lock's own cost, longer is another agent's work the caller should know
/// it stood behind.
pub const QUEUE_NOTE_FROM: Duration = Duration::from_millis(100);

/// Whether a request reads its window and then presses where it read: a press
/// by the words the window shows (`click --ocr`). Between its read and its
/// press, another agent's keys into the same app could change the window, and
/// the press would land where the words used to be — a mirrored phone's row
/// replaced under it (2026-11-09). So it holds its app alone, as a sequence
/// does, for the time it takes.
fn reads_then_presses(command: &ComputerCommand) -> bool {
    command.method == ComputerMethod::Click
        && command.params.get("ocr").and_then(Value::as_bool) == Some(true)
}

impl SequenceLease {
    /// Release a batch or parallel request's last use of an app.
    pub fn release(&mut self, target: &str) -> bool {
        self.by_app.remove(target).is_some()
    }
}

impl SequenceGate {
    fn gate(&self, target: &str) -> Arc<RwLock<()>> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(gates.entry(target.to_owned()).or_default())
    }

    /// Wait for the request's turn in the places [`places_of`] named.
    /// `None`: it needs none.
    #[cfg_attr(not(test), allow(dead_code))]
    pub async fn enter(
        &self,
        command: &ComputerCommand,
        names: &BTreeSet<String>,
    ) -> Result<Option<SequenceLease>, ComputerUseError> {
        self.enter_within(command, names, TURN_WAIT).await
    }

    /// Cancelling a queued request must drop partially acquired turns,
    /// even when the person has already resumed by the time this task wakes.
    pub async fn enter_request(
        &self,
        command: &ComputerCommand,
        names: &BTreeSet<String>,
        wait: Duration,
        generation: Option<u64>,
    ) -> Result<Option<SequenceLease>, ComputerUseError> {
        let turn = self.enter_within(command, names, wait);
        let Some(generation) = generation else {
            return turn.await;
        };
        tokio::select! {
            biased;
            () = super::guard::stopped_after(generation) => Err(super::input_policy::revoked()),
            result = turn => result,
        }
    }

    pub async fn enter_within(
        &self,
        command: &ComputerCommand,
        names: &BTreeSet<String>,
        wait: Duration,
    ) -> Result<Option<SequenceLease>, ComputerUseError> {
        let mut lease = SequenceLease::default();
        let mut longest = Duration::ZERO;
        let deadline = tokio::time::Instant::now() + wait;
        let mut note = |lease: &mut SequenceLease, target: &str, since: std::time::Instant| {
            let took = since.elapsed();
            if took > longest {
                longest = took;
                lease.waited_for = Some(target.to_owned());
            }
            lease.waited += took;
        };
        if names.is_empty() && !is_sequence(command.method) {
            return Ok(None);
        }
        // Take app and desktop reservations in one consistent order for
        // both single actions and sequences. Dropping this future releases
        // any reservations already acquired.
        for target in names {
            let since = std::time::Instant::now();
            if is_sequence(command.method) || target == DESKTOP || reads_then_presses(command) {
                let held = tokio::time::timeout_at(deadline, self.gate(target).write_owned())
                    .await
                    .map_err(|_| busy(target))?;
                lease.by_app.insert(target.clone(), held);
            } else {
                let held = tokio::time::timeout_at(deadline, self.gate(target).read_owned())
                    .await
                    .map_err(|_| busy(target))?;
                lease._shared.push(held);
            }
            note(&mut lease, target, since);
        }
        Ok(Some(lease))
    }
}

/// Resolving apps may itself take a provider round trip. Report it apart
/// from contention, including in JSON refusals, without changing delivery
/// or retry information.
#[derive(Debug, Default)]
pub struct Delay {
    pub resolving: Duration,
    pub waited: Duration,
    pub behind: Option<String>,
}

impl Delay {
    #[must_use]
    pub fn note(&self, mut answer: zerocode_hookd::TeamAnswer) -> zerocode_hookd::TeamAnswer {
        if self.waited.max(self.resolving) < QUEUE_NOTE_FROM {
            return answer;
        }
        let ok = answer.exit_code == 0;
        let stream = if ok {
            &mut answer.stdout
        } else {
            &mut answer.stderr
        };
        let Ok(mut said) = serde_json::from_str::<Value>(stream.trim_end()) else {
            return answer;
        };
        if said.get("ok") != Some(&Value::Bool(ok)) {
            return answer;
        }
        said["queue"] = json!({
            "waitedMs": u64::try_from(self.waited.as_millis()).unwrap_or(u64::MAX),
            "resolveMs": u64::try_from(self.resolving.as_millis()).unwrap_or(u64::MAX),
            "behind": self.behind,
        });
        *stream = format!("{said}\n");
        answer
    }
}

const fn is_sequence(method: ComputerMethod) -> bool {
    matches!(
        method,
        ComputerMethod::Batch | ComputerMethod::Parallel | ComputerMethod::RecipeRun
    )
}

/// Whether a request waits for a sequence at all. Looks and the stop never do.
#[must_use]
pub fn takes_a_turn(command: &ComputerCommand) -> bool {
    is_sequence(command.method) || command.method.acts() || command.params["restoreWindow"] == true
}

/// A request that can change the desktop, even when a look restores a window.
pub(crate) fn can_change(command: &ComputerCommand) -> bool {
    takes_a_turn(command) && !zerocode_core::computer_use::parallel_only_looks(command)
}

fn busy(target: &str) -> ComputerUseError {
    ComputerUseError::new(
        zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY,
        format!(
            "another agent's sequence has held {target} for {} s; nothing was done. Try again when it ends, or work elsewhere",
            TURN_WAIT.as_secs()
        ),
    )
}

/// Where a request takes its turn, and when a batch is done with each place.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// The places the request acts in.
    pub names: BTreeSet<String>,
    /// For a batch, the places each step is the last one to act in, by the
    /// step's number as the walk counts them (from 1): after that step the
    /// batch never acts in them again, so they can be let go
    /// ([`SequenceLease::release`]). A batch that comes back to an app keeps
    /// it until its last step there, so steps that rely on each other in one
    /// app are never cut apart. Empty for any other request.
    pub last_steps: HashMap<usize, Vec<String>>,
    /// Groups in request order, including read-only groups.
    pub groups: Vec<Group>,
    pub owners: Owners,
}

/// Process identities resolved before queuing, shared across a request's
/// worker threads. The app name remains intact for authorization and logs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Owners(Arc<HashMap<String, Value>>);

impl Owners {
    pub(super) fn pin(&self, params: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        if let Some(owner) = self.0.get(&asked_by(params)) {
            params["requestOwner"] = owner.clone();
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn record(&mut self, params: &Value, lane: &str, started: u64) -> Option<()> {
        let pid = lane
            .strip_prefix("pid:")?
            .parse::<i32>()
            .ok()
            .filter(|pid| *pid > 0)?;
        if !(1..(1_u64 << f64::MANTISSA_DIGITS)).contains(&started) {
            return None;
        }
        let owner = json!({"pid":pid,"started":started});
        let pins = Arc::make_mut(&mut self.0);
        // An alias, an explicit pid and clicks derived from a mark must
        // agree. A changed process during lookup invalidates this request.
        let keys = [asked_by(params), format!("app:{lane}")];
        if keys
            .iter()
            .any(|key| pins.get(key).is_some_and(|held| held != &owner))
        {
            return None;
        }
        for key in keys {
            pins.insert(key, owner.clone());
        }
        Some(())
    }
}

/// Earlier groups touching the same resource must finish first. Release
/// the app only after the final group that acts in it or checks the result.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub steps: Vec<Vec<String>>,
    pub after: Vec<usize>,
    pub release: Vec<String>,
}

/// A single request's turns. Never hold this mutex across provider work.
pub struct Parallel {
    pub groups: Vec<Group>,
    pub lease: Mutex<Option<SequenceLease>>,
}

impl Parallel {
    pub fn finished(&self, group: &Group) {
        if !group.release.is_empty()
            && let Some(lease) = self
                .lease
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut()
        {
            for name in &group.release {
                lease.release(name);
            }
        }
    }
}

/// The places a request acts in. It asks the helper what each app is called —
/// once for each way an app is written in the request — and may read a saved
/// recipe, so it runs off the async loop.
#[must_use]
pub fn places_of(command: &ComputerCommand, root: &Path) -> Option<Places> {
    let opens = command.method.opens_something() || command.method == ComputerMethod::RecipeRun;
    let owners = RefCell::new(Owners::default());
    let mut places = resolved_by(
        command,
        &|params| the_helpers_name(params, opens, &owners),
        &|recipe| apps_a_recipe_names(recipe, root),
    )?;
    places.owners = owners.into_inner();
    Some(places)
}

/// One answer for each way a place is written within one request. Asking the
/// helper is a round trip, and a batch names the same app step after step: a
/// batch of twenty presses in one app asked forty times (2026-11-15).
struct AskedOnce<'a> {
    ask: &'a dyn Fn(&Value) -> Option<String>,
    said: RefCell<HashMap<String, String>>,
}

impl<'a> AskedOnce<'a> {
    fn new(ask: &'a dyn Fn(&Value) -> Option<String>) -> Self {
        Self {
            ask,
            said: RefCell::new(HashMap::new()),
        }
    }

    fn name(&self, params: &Value) -> Option<String> {
        let spelled = asked_by(params);
        if let Some(known) = self.said.borrow().get(&spelled) {
            return Some(known.clone());
        }
        let name = (self.ask)(params)?;
        self.said.borrow_mut().insert(spelled, name.clone());
        Some(name)
    }
}

/// What a place is asked by: the app as it is written, else the window's
/// number, else the desktop — the words [`the_helpers_name`] sends.
fn asked_by(params: &Value) -> String {
    match named_app(params) {
        Some(app) => format!("app:{app}"),
        None => params
            .get("windowId")
            .map_or_else(|| DESKTOP.to_owned(), |window| format!("window:{window}")),
    }
}

fn resolved_by(
    command: &ComputerCommand,
    name: &dyn Fn(&Value) -> Option<String>,
    recipe_apps: &dyn Fn(&ComputerCommand) -> Vec<String>,
) -> Option<Places> {
    let asked = AskedOnce::new(name);
    let mut places = Places::default();
    let steps = match command.method {
        ComputerMethod::Batch => batch_steps(command),
        ComputerMethod::Parallel => return parallel_places(command, &asked),
        ComputerMethod::RecipeRun => {
            // A recipe may use the pointer between its apps, so it holds the desk too.
            places.names.insert(asked.name(&command.params)?);
            places.names.insert(DESKTOP.to_owned());
            for app in recipe_apps(command) {
                places.names.insert(asked.name(&json!({ "app": app }))?);
            }
            return Some(places);
        }
        _ => {
            places.names.insert(asked.name(&command.params)?);
            if uses_desktop(command) {
                places.names.insert(DESKTOP.to_owned());
            }
            return Some(places);
        }
    };
    let mut last: HashMap<String, usize> = HashMap::new();
    for (at, step) in steps.iter().enumerate() {
        visit_resources(step, &asked, |name, acts| {
            // A check following an act still depends on the same app.
            if acts {
                places.names.insert(name.clone());
            }
            if places.names.contains(&name) {
                last.insert(name, at + 1);
            }
        })?;
    }
    for (place, step) in last {
        places.last_steps.entry(step).or_default().push(place);
    }
    Some(places)
}

fn uses_desktop(command: &ComputerCommand) -> bool {
    command.method.takes_the_desk()
        || command.params["foreground"] == true
        || command.params["drive"] == true
        || command.params["restoreWindow"] == true
}

/// An app step can also require the shared pointer. A check uses its
/// app without reserving a new one just for reading.
fn visit_resources(
    words: &[String],
    asked: &AskedOnce<'_>,
    mut visit: impl FnMut(String, bool),
) -> Option<()> {
    let step = parse_command(words).ok()?;
    let acts = step.method.acts();
    if step.method == ComputerMethod::WaitFor {
        // An earlier click may be what opens the app. A passive wait can
        // discover it later, but no write is ever granted an unknown owner.
        if let Some(name) = asked.name(&step.params) {
            visit(name, false);
        }
    } else if acts || step.method.looks_at_an_app() {
        visit(asked.name(&step.params)?, acts);
    }
    if uses_desktop(&step) {
        visit(DESKTOP.to_owned(), true);
    }
    Some(())
}

fn parallel_places(command: &ComputerCommand, asked: &AskedOnce<'_>) -> Option<Places> {
    let mut places = Places::default();
    let mut last = HashMap::<String, usize>::new();
    for (at, steps) in parallel_steps(command).into_iter().enumerate() {
        let mut after = BTreeSet::new();
        let mut uses = BTreeSet::new();
        // Reads take no external turn. They still keep their order relative
        // to other groups for this app inside the same request.
        for step in &steps {
            visit_resources(step, asked, |name, acts| {
                if acts {
                    places.names.insert(name.clone());
                }
                uses.insert(name);
            })?;
        }
        for name in uses {
            if let Some(before) = last.insert(name, at) {
                after.insert(before);
            }
        }
        places.groups.push(Group {
            steps,
            after: after.into_iter().collect(),
            release: Vec::new(),
        });
    }
    for (place, group) in last {
        if places.names.contains(&place) {
            places.groups[group].release.push(place);
        }
    }
    Some(places)
}

fn named_app(params: &Value) -> Option<String> {
    params
        .get("app")
        .or_else(|| params.get("borrowApp"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            params
                .get("look")
                .and_then(Value::as_str)
                .and_then(super::marks::app_of_look)
        })
}

/// Normalize a process-number spelling before comparing it to the helper's reply.
#[cfg(any(target_os = "macos", test))]
fn pid_lane(app: &str) -> Option<String> {
    use zerocode_core::computer_use_protocol::identity::AppQuery;
    match AppQuery::parse(app) {
        Ok(AppQuery::Pid(pid)) => Some(format!("pid:{pid}")),
        _ => None,
    }
}

/// A PID or a window's actual owner identifies a lane. The spelling an
/// unavailable helper echoed is not proof that two aliases are independent.
#[cfg(any(target_os = "macos", test))]
fn resolved_name(
    params: &Value,
    opens: bool,
    owners: &RefCell<Owners>,
    request: impl FnOnce(Value) -> Option<Value>,
) -> Option<String> {
    let app = named_app(params);
    let expected = app.as_deref().and_then(pid_lane);
    let ask = if let Some(app) = app {
        json!({ "app": app })
    } else if let Some(window) = params.get("windowId") {
        json!({ "windowId": window })
    } else {
        return Some(DESKTOP.to_owned());
    };
    let answer = request(ask)?;
    let key = answer["key"].as_str()?;
    // Launches and recipes may name an app before it exists. An unresolved
    // launch shares the desktop lane until that request ends.
    if opens && key.starts_with("app:") {
        return Some(DESKTOP.to_owned());
    }
    let lane = pid_lane(key)?;
    if expected.as_ref().is_some_and(|pid| *pid != lane) {
        return None;
    }
    owners
        .borrow_mut()
        .record(params, &lane, answer["processStart"].as_u64()?)?;
    Some(lane)
}

#[cfg(all(target_os = "macos", not(test)))]
fn the_helpers_name(params: &Value, opens: bool, owners: &RefCell<Owners>) -> Option<String> {
    use super::session::{ProviderSession as _, SessionFailure};
    resolved_name(params, opens, owners, |asked| {
        let session = super::standing_session().ok()?;
        match session.request("appKey", asked) {
            Ok(answer) => Some(answer),
            Err(SessionFailure::Provider(_)) => None,
            Err(SessionFailure::Transport(error)) => {
                let _ = super::discard(&session, error);
                None
            }
        }
    })
}

#[cfg(all(not(target_os = "macos"), not(test)))]
fn the_helpers_name(_: &Value, _: bool, _: &RefCell<Owners>) -> Option<String> {
    // These providers use shared desktop input even for app commands.
    super::input_policy::ensure_current().ok()?;
    Some(DESKTOP.to_owned())
}

#[cfg(test)]
fn the_helpers_name(params: &Value, _: bool, _: &RefCell<Owners>) -> Option<String> {
    Some(written_name(params))
}

#[cfg(test)]
fn written_name(params: &Value) -> String {
    named_app(params).map_or_else(|| DESKTOP.to_owned(), |app| app.trim().to_lowercase())
}

#[cfg(test)]
fn places_by(
    command: &ComputerCommand,
    name: &dyn Fn(&Value) -> String,
    recipe_apps: &dyn Fn(&ComputerCommand) -> Vec<String>,
) -> Places {
    resolved_by(command, &|params| Some(name(params)), recipe_apps).expect("known test apps")
}

/// Every app a saved recipe's desktop steps name, its placeholders filled.
fn apps_a_recipe_names(command: &ComputerCommand, root: &Path) -> Vec<String> {
    let name = command
        .params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Ok((_, text)) = super::recipes::show(root, name) else {
        return Vec::new();
    };
    let values = command
        .params
        .get("recipeParams")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    recipe_lines(&text)
        .unwrap_or_default()
        .into_iter()
        .filter(|line| line.tool == RecipeTool::Computer)
        .filter_map(|line| {
            let filled = recipe_fill(&line.argv, &values).unwrap_or(line.argv);
            let at = filled.iter().position(|word| word == "--app")?;
            filled.get(at + 1).cloned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn command(method: ComputerMethod, params: Value) -> ComputerCommand {
        ComputerCommand {
            method,
            params,
            json: true,
        }
    }

    /// What a request holds, with a helper that knows every app by its lowercase word.
    fn names(command: &ComputerCommand) -> BTreeSet<String> {
        places_by(command, &written_name, &|_| Vec::new()).names
    }

    async fn turn(
        gate: &SequenceGate,
        command: &ComputerCommand,
    ) -> Result<Option<SequenceLease>, ComputerUseError> {
        let names = if takes_a_turn(command) {
            names(command)
        } else {
            BTreeSet::new()
        };
        gate.enter_within(command, &names, SHORT).await
    }

    fn batch(steps: &[&[&str]]) -> ComputerCommand {
        let lines: Vec<Vec<String>> = steps
            .iter()
            .map(|step| step.iter().map(|word| (*word).to_owned()).collect())
            .collect();
        let argv: Vec<String> = ["batch", "--commands", &json!(lines).to_string()]
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        parse_command(&argv).expect("a batch")
    }

    const SHORT: Duration = Duration::from_millis(20);

    #[test]
    fn human_drive_holds_the_same_desktop_as_foreground() {
        let mut driven = command(
            ComputerMethod::Click,
            json!({"app":"Fixture","drive":true,"speed":"human"}),
        );
        assert!(names(&driven).contains(DESKTOP));
        driven.params["drive"] = false.into();
        assert!(!names(&driven).contains(DESKTOP));
    }

    /// A press by the window's words reads and then presses, so it holds its
    /// app alone: another agent's keys into that app wait until it pressed,
    /// and it waits for keys already going in. Plain presses still share, and
    /// another app is never held up.
    #[tokio::test]
    async fn a_press_by_the_windows_words_holds_its_app_alone_while_it_reads_and_presses() {
        let gate = SequenceGate::default();
        let by_words = command(
            ComputerMethod::Click,
            json!({"app": "iPhone Mirroring", "ocr": true, "text": "Weather"}),
        );
        let keys = command(
            ComputerMethod::TypeText,
            json!({"app": "iPhone Mirroring", "text": "seoul"}),
        );
        let pressing = turn(&gate, &by_words).await.unwrap();
        assert_eq!(
            turn(&gate, &keys).await.unwrap_err().code,
            zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY
        );
        let elsewhere = command(
            ComputerMethod::TypeText,
            json!({"app": "Notes", "text": "x"}),
        );
        assert!(turn(&gate, &elsewhere).await.is_ok());
        drop(pressing);
        let typing = turn(&gate, &keys).await.unwrap();
        assert_eq!(
            turn(&gate, &by_words).await.unwrap_err().code,
            zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY,
            "it waits for keys already going in"
        );
        drop(typing);
        let plain = command(
            ComputerMethod::Click,
            json!({"app": "Notes", "x": 1, "y": 1}),
        );
        let _first = turn(&gate, &plain).await.unwrap();
        assert!(turn(&gate, &plain).await.is_ok(), "plain presses share");
    }

    /// B4 (2026-11-09): a batch holds each app until its last step there, and
    /// no longer — an app it comes back to is held through the steps between.
    #[test]
    fn a_batch_names_the_step_after_which_it_never_acts_in_an_app_again() {
        let notes_then_back = batch(&[
            &["click", "--app", "Notes", "--x", "1", "--y", "1"],
            &["click", "--app", "Notes", "--x", "2", "--y", "2"],
            &["click", "--app", "Mail", "--x", "1", "--y", "1"],
            &["click", "--app", "Notes", "--x", "3", "--y", "3"],
        ]);
        let last = places_by(&notes_then_back, &written_name, &|_| Vec::new()).last_steps;
        assert_eq!(last.get(&3), Some(&vec!["mail".to_string()]), "{last:?}");
        assert_eq!(
            last.get(&4),
            Some(&vec!["notes".to_string()]),
            "Notes is held through Mail: {last:?}"
        );
        assert!(!last.contains_key(&1) && !last.contains_key(&2));
        let plain = command(
            ComputerMethod::Click,
            json!({"app": "Notes", "x": 1, "y": 1}),
        );
        assert!(
            places_by(&plain, &written_name, &|_| Vec::new())
                .last_steps
                .is_empty(),
            "only a batch lets go early"
        );
    }

    #[test]
    fn a_batch_keeps_its_app_through_a_final_check_and_reserves_no_passive_app() {
        let request = batch(&[
            &["click", "--app", "A", "--x", "1", "--y", "2"],
            &[
                "wait-for",
                "--app",
                "A",
                "--text",
                "Done",
                "--timeout-ms",
                "500",
            ],
            &[
                "wait-for",
                "--app",
                "B",
                "--text",
                "Done",
                "--timeout-ms",
                "500",
            ],
        ]);
        let places = places_by(&request, &written_name, &|_| Vec::new());
        assert_eq!(places.names, BTreeSet::from(["a".to_owned()]));
        assert_eq!(
            places.last_steps,
            HashMap::from([(2, vec!["a".to_owned()])])
        );
    }

    /// Let go of an app the batch is done with, and another agent's act there
    /// takes its turn while the batch still holds the app it works in now.
    #[tokio::test]
    async fn an_app_a_batch_is_done_with_is_another_agents_at_once() {
        let gate = SequenceGate::default();
        let walking = batch(&[
            &["click", "--app", "Notes", "--x", "1", "--y", "1"],
            &["click", "--app", "Mail", "--x", "1", "--y", "1"],
        ]);
        let mut lease = turn(&gate, &walking).await.unwrap().expect("a lease");
        let in_notes = command(
            ComputerMethod::TypeText,
            json!({"app": "Notes", "text": "x"}),
        );
        let in_mail = command(
            ComputerMethod::TypeText,
            json!({"app": "Mail", "text": "x"}),
        );
        assert_eq!(
            turn(&gate, &in_notes).await.unwrap_err().code,
            zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY,
            "held while the batch may still act there"
        );
        assert!(lease.release("notes"), "the batch held Notes to let it go");
        assert!(
            turn(&gate, &in_notes).await.is_ok(),
            "Notes is free once the batch is done with it"
        );
        assert_eq!(
            turn(&gate, &in_mail).await.unwrap_err().code,
            zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY,
            "the app it works in now is still its"
        );
        assert!(!lease.release("notes"), "let go once");
        drop(lease);
        assert!(turn(&gate, &in_mail).await.is_ok());
    }

    #[tokio::test]
    async fn a_parallel_holds_an_app_until_the_last_check_but_not_a_slower_neighbour() {
        let gate = SequenceGate::default();
        let request = command(
            ComputerMethod::Parallel,
            json!({"commands": [
                [["click", "--app", "A", "--x", "1", "--y", "2"]],
                [["get-app-state", "--app", "A"]],
                [["click", "--app", "B", "--x", "3", "--y", "4"]],
            ]}),
        );
        let places = places_by(&request, &written_name, &|_| Vec::new());
        let parallel = Parallel {
            groups: places.groups,
            lease: Mutex::new(
                turn(&gate, &request)
                    .await
                    .expect("the request holds both apps"),
            ),
        };
        let can_enter = |app| gate.gate(app).try_read_owned().is_ok();
        parallel.finished(&parallel.groups[0]);
        assert!(!can_enter("a"));
        parallel.finished(&parallel.groups[1]);
        assert!(can_enter("a"));
        assert!(!can_enter("b"));
        parallel.finished(&parallel.groups[2]);
        assert!(can_enter("b"));
    }

    #[test]
    fn explicit_foreground_in_different_apps_takes_the_one_desktop_in_order() {
        let request = command(
            ComputerMethod::Parallel,
            json!({"commands": [
                [["click", "--app", "A", "--x", "1", "--y", "2", "--foreground"]],
                [["click", "--app", "B", "--x", "3", "--y", "4", "--foreground"]],
                [["click", "--app", "C", "--x", "3", "--y", "4"]],
            ]}),
        );
        let places = places_by(&request, &written_name, &|_| Vec::new());
        assert!(places.names.contains(DESKTOP));
        assert_eq!(places.groups[1].after, [0]);
        assert!(places.groups[2].after.is_empty());
    }

    #[test]
    fn independent_groups_pass_a_busy_lane_and_the_join_waits_for_both() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dependencies = [vec![], vec![0], vec![], vec![1, 2], vec![3], vec![3]];
        let items: Vec<_> = dependencies.iter().enumerate().collect();
        let done = dependencies.each_ref().map(|_| AtomicBool::new(false));
        let (send, receive) = std::sync::mpsc::channel();
        let receive = Mutex::new(receive);
        let answers = crate::agent_tools_runtime::at_most_at_once(
            &items,
            2,
            |(_, parents)| parents.as_slice(),
            || (),
            |&(at, parents)| {
                assert!(
                    parents
                        .iter()
                        .all(|&index| done[index].load(Ordering::Acquire))
                );
                if at == 0 {
                    receive
                        .lock()
                        .expect("the gate")
                        .recv_timeout(Duration::from_secs(5))
                        .expect("the other lane must run before the second group on this lane");
                } else if at == 2 {
                    send.send(()).expect("the first group");
                }
                done[at].store(true, Ordering::Release);
                at
            },
            |reason| panic!("{reason}"),
        );
        assert_eq!(answers, [0, 1, 2, 3, 4, 5]);
    }

    /// An answer that stood behind another agent's work says how long and
    /// behind what. Plain text and fast requests are unchanged.
    #[test]
    fn an_answer_that_waited_for_its_turn_says_how_long_and_behind_what() {
        let answer = |stdout: &str, exit_code| zerocode_hookd::TeamAnswer {
            stdout: stdout.to_owned(),
            stderr: String::new(),
            exit_code,
        };
        let waited = Duration::from_millis(1_250);
        let delay = |waited| Delay {
            resolving: Duration::ZERO,
            waited,
            behind: Some("pid:42".into()),
        };
        let noted = delay(waited).note(answer("{\"ok\":true,\"result\":{}}\n", 0));
        let said: Value = serde_json::from_str(noted.stdout.trim()).unwrap();
        assert_eq!(said["queue"]["waitedMs"], 1_250);
        assert_eq!(said["queue"]["behind"], "pid:42");
        assert!(noted.stdout.ends_with('\n'));

        let refusal = crate::agent_tools_runtime::computer_cli_error(true, "test", "test");
        let failed = Delay {
            resolving: waited,
            ..Delay::default()
        }
        .note(refusal);
        let report: Value = serde_json::from_str(failed.stderr.trim()).expect("refusal");
        assert_eq!(report["queue"]["resolveMs"], 1_250);
        assert_eq!(report["queue"]["waitedMs"], 0);
        assert_eq!(report["error"]["delivery"], "not_delivered");
        assert!(failed.stdout.is_empty());
        assert_eq!(failed.exit_code, 1);

        let quick = Duration::from_millis(3);
        for (stdout, code, took) in [
            ("{\"ok\":true,\"result\":{}}\n", 0, quick),
            ("{\"ok\":false,\"error\":{}}\n", 1, waited),
            ("Done.\n", 0, waited),
        ] {
            assert_eq!(delay(took).note(answer(stdout, code)).stdout, stdout);
        }
    }

    #[tokio::test]
    async fn a_sequence_holds_up_nothing_in_another_app() {
        let gate = SequenceGate::default();
        let _owner = turn(
            &gate,
            &batch(&[&["click", "--app", "Notes", "--x", "1", "--y", "1"]]),
        )
        .await
        .unwrap();
        let other = command(ComputerMethod::Click, json!({"app": "KakaoTalk"}));
        assert!(turn(&gate, &other).await.is_ok());
    }

    #[tokio::test]
    async fn a_sequence_holds_up_acts_in_its_own_app_until_it_ends() {
        let gate = SequenceGate::default();
        let owner = turn(
            &gate,
            &batch(&[&["click", "--app", "Notes", "--x", "1", "--y", "1"]]),
        )
        .await
        .unwrap();
        let same = command(ComputerMethod::Click, json!({"app": "notes"}));
        assert_eq!(
            turn(&gate, &same).await.unwrap_err().code,
            zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY
        );
        drop(owner);
        assert!(turn(&gate, &same).await.is_ok());
    }

    #[tokio::test]
    async fn looks_sensors_and_the_stop_never_wait() {
        let gate = SequenceGate::default();
        let _owner = turn(
            &gate,
            &batch(&[&["click", "--app", "Notes", "--x", "1", "--y", "1"]]),
        )
        .await
        .unwrap();
        for method in [
            ComputerMethod::GetAppState,
            ComputerMethod::Observe,
            ComputerMethod::Stop,
            ComputerMethod::Status,
            ComputerMethod::Watch,
            ComputerMethod::SoundWait,
            ComputerMethod::SoundRead,
            ComputerMethod::Wait,
            ComputerMethod::WaitFor,
        ] {
            let look = command(method, json!({"app": "Notes"}));
            assert!(
                turn(&gate, &look).await.unwrap().is_none(),
                "{method:?} takes no turn"
            );
        }
    }

    #[tokio::test]
    async fn two_lone_acts_in_one_app_do_not_wait_for_each_other() {
        let gate = SequenceGate::default();
        let first = command(ComputerMethod::Click, json!({"app": "Notes"}));
        let _one = turn(&gate, &first).await.unwrap();
        assert!(turn(&gate, &first).await.is_ok());
    }

    #[tokio::test]
    async fn a_desktop_sequence_holds_up_other_desktop_acts_only() {
        let gate = SequenceGate::default();
        let _owner = turn(&gate, &batch(&[&["mouse-click", "--x", "1", "--y", "1"]]))
            .await
            .unwrap();
        let desktop = command(ComputerMethod::MouseClick, json!({"x": 1, "y": 1}));
        assert!(turn(&gate, &desktop).await.is_err());
        let scoped = command(ComputerMethod::Click, json!({"app": "Notes"}));
        assert!(turn(&gate, &scoped).await.is_ok());
    }

    #[tokio::test]
    async fn two_spellings_of_one_app_are_one_place() {
        let one_name = |params: &Value| -> String {
            match params["app"].as_str() {
                Some("Notes" | "com.apple.Notes" | "pid:42") => "pid:42".to_owned(),
                _ => written_name(params),
            }
        };
        let none = |_: &ComputerCommand| Vec::new();
        let gate = SequenceGate::default();
        let owner = batch(&[&["click", "--app", "Notes", "--x", "1", "--y", "1"]]);
        let _owner = gate
            .enter_within(&owner, &places_by(&owner, &one_name, &none).names, SHORT)
            .await
            .unwrap();
        for spelling in ["com.apple.Notes", "pid:42"] {
            let same = command(ComputerMethod::Click, json!({ "app": spelling }));
            let names = places_by(&same, &one_name, &none).names;
            assert_eq!(
                gate.enter_within(&same, &names, SHORT)
                    .await
                    .unwrap_err()
                    .code,
                zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY,
                "{spelling}"
            );
        }
    }

    #[test]
    fn a_recipe_holds_every_app_its_steps_name() {
        let recipe = command(ComputerMethod::RecipeRun, json!({ "name": "errand" }));
        let held = places_by(&recipe, &written_name, &|_| {
            vec!["Notes".to_owned(), "KakaoTalk".to_owned()]
        })
        .names;
        assert_eq!(
            held.into_iter().collect::<Vec<_>>(),
            ["desktop", "kakaotalk", "notes"]
        );
    }

    /// The helper is asked what an app is called once for each way the request
    /// writes it, however many steps name it: a batch of twenty presses in one
    /// app asked forty times before (2026-11-15).
    #[test]
    fn a_batch_asks_the_helper_once_for_each_app_it_names() {
        let asks = std::cell::Cell::new(0_u32);
        let counted = |params: &Value| {
            asks.set(asks.get() + 1);
            written_name(params)
        };
        let lines: Vec<Vec<String>> = (0..20)
            .map(|at| {
                let app = if at % 5 == 4 { "Mail" } else { "Notes" };
                ["click", "--app", app, "--x", "1", "--y", "1"]
                    .map(str::to_owned)
                    .to_vec()
            })
            .collect();
        let twenty = command(ComputerMethod::Batch, json!({ "commands": lines }));
        let places = places_by(&twenty, &counted, &|_| Vec::new());
        assert_eq!(asks.get(), 2, "one ask for Notes and one for Mail");
        assert_eq!(
            places.names.iter().map(String::as_str).collect::<Vec<_>>(),
            ["mail", "notes"]
        );
        assert_eq!(
            places.last_steps.get(&20),
            Some(&vec!["mail".to_string()]),
            "{:?}",
            places.last_steps
        );
    }

    /// Two spellings of one app are two asks: only the helper knows they are
    /// one app, and its answer is what makes them one place.
    #[test]
    fn two_spellings_of_an_app_are_asked_apart_and_held_as_the_helper_names_them() {
        let asks = std::cell::Cell::new(0_u32);
        let one_app = |_: &Value| {
            asks.set(asks.get() + 1);
            "pid:41".to_owned()
        };
        let two = batch(&[
            &["click", "--app", "Notes", "--x", "1", "--y", "1"],
            &["click", "--app", "com.apple.Notes", "--x", "2", "--y", "2"],
        ]);
        let places = places_by(&two, &one_app, &|_| Vec::new());
        assert_eq!(asks.get(), 2);
        assert_eq!(places.names.into_iter().collect::<Vec<_>>(), ["pid:41"]);
    }

    #[test]
    fn aliases_in_a_read_only_request_are_ordered_without_reserving_the_app() {
        let request = command(
            ComputerMethod::Parallel,
            json!({ "commands": [
                [["get-app-state", "--app", "A"]], [["list-windows", "--app", "alias"]]
            ]}),
        );
        let places = resolved_by(&request, &|_| Some("pid:1".into()), &|_| Vec::new())
            .expect("both names were resolved");
        assert!(places.names.is_empty());
        assert_eq!(places.groups[1].after, [0]);
        assert!(resolved_by(&request, &|_| None, &|_| Vec::new()).is_none());
    }

    #[test]
    fn a_failed_lookup_never_treats_a_spelling_as_an_independent_app() {
        let app = json!({ "app": "Fixture" });
        let owners = RefCell::new(Owners::default());
        for reply in [
            None,
            Some(json!({})),
            Some(json!({"key":"app:fixture"})),
            Some(json!({"key":"desktop"})),
            Some(json!({"key":"pid:17"})),
        ] {
            assert_eq!(resolved_name(&app, false, &owners, |_| reply), None);
        }
        let resolve = |params: &Value, start: u64| {
            resolved_name(params, false, &owners, |_| {
                Some(json!({"key":"pid:17","processStart":start}))
            })
        };
        assert_eq!(resolve(&app, 1).as_deref(), Some("pid:17"));
        assert_eq!(
            resolve(&json!({"app":"pid:17"}), 1).as_deref(),
            Some("pid:17")
        );
        assert!(resolve(&json!({"app":"pid:18"}), 1).is_none());
        assert!(
            resolve(&json!({"app":"alias"}), 2).is_none(),
            "the PID was reused"
        );
        let mut input = json!({"borrowApp":"Fixture"});
        owners.borrow().pin(&mut input);
        assert_eq!(input["requestOwner"], json!({"pid":17, "started":1}));
        assert_eq!(
            resolved_name(&app, true, &owners, |_| Some(json!({"key":"app:fixture"}))).as_deref(),
            Some(DESKTOP)
        );
    }

    #[test]
    fn an_app_can_appear_during_a_passive_wait_but_a_missing_writer_fails_preflight() {
        let launch = ["click", "--app", "A", "--x", "1", "--y", "2"];
        let wait = [
            "wait-for",
            "--app",
            "B",
            "--text",
            "Ready",
            "--timeout-ms",
            "100",
        ];
        let resolve = |params: &Value| (params["app"] == "A").then(|| "pid:1".to_string());
        let check = |request: ComputerCommand| resolved_by(&request, &resolve, &|_| Vec::new());
        let places = check(batch(&[&launch, &wait])).expect("B need not exist yet");
        assert_eq!(places.names, BTreeSet::from(["pid:1".to_owned()]));
        assert!(
            check(batch(&[
                &launch,
                &wait,
                &["type-text", "--app", "B", "--text", "input"]
            ]))
            .is_none()
        );
    }

    #[test]
    fn stop_frees_a_partially_reserved_sequence_even_after_resume() {
        use super::super::guard;
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime")
            .block_on(async {
                let gate = SequenceGate::default();
                let locked = gate.gate("b").write_owned().await;
                let request = command(ComputerMethod::Parallel, json!({}));
                let names = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
                let generation = guard::stop_generation();
                let turn = gate.enter_request(&request, &names, TURN_WAIT, Some(generation));
                tokio::pin!(turn);
                tokio::select! {
                    biased;
                    result = &mut turn => panic!("must wait on b: {result:?}"),
                    () = tokio::task::yield_now() => {}
                }
                assert!(
                    gate.gate("a").try_read_owned().is_err(),
                    "already holding a"
                );
                guard::stop_with("test stop", || true);
                guard::lift();
                let error = tokio::time::timeout(Duration::from_secs(2), turn)
                    .await
                    .expect("a stop wakes the request")
                    .expect_err("the old request is refused");
                assert_eq!(
                    error.code,
                    zerocode_core::computer_use_protocol::error_code::STOPPED
                );
                assert!(
                    gate.gate("a").try_read_owned().is_ok(),
                    "partial reservation released"
                );
                drop(locked);
                let old = gate
                    .enter_request(&request, &names, TURN_WAIT, Some(generation))
                    .await;
                assert!(old.is_err(), "a free gate cannot revive an older request");
            });
    }

    #[tokio::test]
    async fn a_single_activation_or_window_restore_cannot_cut_into_desktop_input() {
        let gate = SequenceGate::default();
        let walking = batch(&[
            &["mouse-click", "--x", "5", "--y", "7"],
            &["key", "--key", "tab"],
        ]);
        let held = turn(&gate, &walking).await.expect("holds the desktop");
        for action in [
            command(ComputerMethod::Activate, json!({"app":"B"})),
            command(
                ComputerMethod::GetAppState,
                json!({"app":"B","restoreWindow":true}),
            ),
            command(ComputerMethod::Click, json!({"app":"B","foreground":true})),
        ] {
            assert!(can_change(&action));
            assert!(names(&action).contains(DESKTOP));
            assert_eq!(
                turn(&gate, &action)
                    .await
                    .expect_err("desktop is busy")
                    .code,
                zerocode_core::computer_use_protocol::error_code::SEQUENCE_BUSY
            );
        }
        drop(held);
        assert!(
            turn(
                &gate,
                &command(ComputerMethod::Activate, json!({"app":"B"}))
            )
            .await
            .is_ok()
        );
    }

    #[test]
    fn a_parallel_releases_each_app_at_the_end_of_its_own_group() {
        let groups = json!([
            [["click", "--app", "Notes", "--x", "1", "--y", "1"]],
            [["click", "--app", "Mail", "--x", "1", "--y", "1"]],
        ]);
        let parallel = command(ComputerMethod::Parallel, json!({ "commands": groups }));
        let places = places_by(&parallel, &written_name, &|_| Vec::new());
        assert_eq!(
            places.names.iter().map(String::as_str).collect::<Vec<_>>(),
            ["mail", "notes"]
        );
        assert!(places.last_steps.is_empty(), "{:?}", places.last_steps);
        assert_eq!(places.groups[0].release, ["notes"]);
        assert_eq!(places.groups[1].release, ["mail"]);
        assert!(places.groups.iter().all(|group| group.after.is_empty()));
    }

    #[test]
    fn aliases_join_the_same_lane_through_the_last_look() {
        let a = json!(["click", "--app", "A", "--x", "1", "--y", "2"]);
        let b = json!(["click", "--app", "B", "--x", "3", "--y", "4"]);
        let groups = json!([
            [a, a],
            [b],
            [b, a],
            [["get-app-state", "--app", "alias"]],
            [b],
        ]);
        let request = command(ComputerMethod::Parallel, json!({ "commands": groups }));
        let asks = std::cell::Cell::new(0);
        let places = places_by(
            &request,
            &|params| {
                asks.set(asks.get() + 1);
                if params["app"] == "B" {
                    "pid:2"
                } else {
                    "pid:1"
                }
                .to_owned()
            },
            &|_| Vec::new(),
        );
        assert_eq!(asks.get(), 3);
        assert_eq!(places.groups[2].after, [0, 1]);
        for group in &places.groups[..3] {
            assert!(group.release.is_empty());
        }
        assert_eq!(places.groups[3].after, [2]);
        assert_eq!(places.groups[4].after, [2]);
        assert_eq!(places.groups[3].release, ["pid:1"]);
        assert_eq!(places.groups[4].release, ["pid:2"]);
    }

    /// A look takes no turn: a parallel of looks alone holds no place, so it
    /// waits behind nobody's batch.
    #[test]
    fn a_parallel_of_looks_holds_no_place() {
        let groups = json!([
            [["get-app-state", "--app", "Notes", "--json"]],
            [["get-app-state", "--app", "Mail", "--json"]],
        ]);
        let looks = command(ComputerMethod::Parallel, json!({ "commands": groups }));
        assert!(
            places_by(&looks, &written_name, &|_| Vec::new())
                .names
                .is_empty()
        );
    }

    /// An app written by its process number is its own lane name, as the
    /// helper names it: no round trip is needed to learn it.
    #[test]
    fn an_app_written_by_its_pid_is_its_own_lane() {
        assert_eq!(pid_lane("pid:4821").as_deref(), Some("pid:4821"));
        assert_eq!(pid_lane("  pid:07 ").as_deref(), Some("pid:7"));
        for named in ["Notes", "pid:", "pid:0", "pid:x", "PID:7"] {
            assert_eq!(pid_lane(named), None, "{named}");
        }
    }
}
