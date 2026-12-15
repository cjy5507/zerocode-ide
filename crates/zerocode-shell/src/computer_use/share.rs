//! The apps agents work in, held by the window (t-73906; the rule is core
//! `computer_use_protocol::share`).
//!
//! A command is admitted here before it acts. By default it goes at once and its
//! app joins the ones in use. The band paints them (`computer:share-state`) and
//! offers "take control", "hand back" and "end sharing"; a request admitted under
//! one generation is refused at its next provider step once the person took
//! control. A card (`computer:share`, answered by `computer_confirm_answer`) asks
//! only when the person ended an app's use or requires sharing. With sharing
//! required, an app whose card went unanswered waits (t-74826): the band names it
//! and offers the hand-over (`computer_share_hand_over`), and the card is raised
//! again only after the quiet.
//!
//! A use that is over leaves by itself ([`lapse`], the rule is `Share::lapse`):
//! every request lets go of what is over before it is judged, and while
//! anything is in use the window looks every few seconds, so the band closes
//! with no press when the last app quit or went quiet.

use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(not(test))]
use std::sync::{Arc, Mutex, RwLock};

use serde::Serialize;
use serde_json::{Value, json};
use zerocode_core::agent_emulator::physical::IPHONE_MIRRORING_APP;
use zerocode_core::computer_use::ComputerMethod;
#[cfg(test)]
pub(crate) use zerocode_core::computer_use_protocol::share::SHARE_ASK_AGAIN_MS;
#[cfg(test)]
pub(crate) use zerocode_core::computer_use_protocol::share::SHARE_USE_LAPSES_MS;
use zerocode_core::computer_use_protocol::share::{
    Answer, Gate, Reach, SHARE_ASK_MS, Share, app_key, named_app_key, took_control, unread_name,
};

use super::ComputerUseError;
use super::confirm::Decision;

/// The card the window raises: which app an agent asks for, how long the
/// window waits before the person's silence is the answer, and whether
/// sharing is required — then silence keeps the agent waiting rather than
/// lets it go on unshared, and the card's clock says so.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareAsk {
    pub(crate) id: String,
    pub(crate) app: String,
    #[serde(rename = "timeoutMs")]
    pub(crate) timeout_ms: u64,
    pub(crate) required: bool,
}

pub(crate) type Asker = dyn Fn(&ShareAsk) -> Decision + Send + Sync;
pub(crate) type Notice = dyn Fn(&Value) + Send + Sync;

/// The window's verbs that are never held to a share: a stop, a resume, a
/// status, the person's turn.
const NEVER_HELD: [ComputerMethod; 4] = [
    ComputerMethod::Stop,
    ComputerMethod::Resume,
    ComputerMethod::Status,
    ComputerMethod::Handoff,
];

/// The share and the words a person knows each app by.
#[derive(Default)]
struct Held {
    share: Share,
    labels: BTreeMap<String, String>,
    panel_revision: u64,
    panel_first_revision: u64,
    panel_share: (Presented, u64),
    panel_label: String,
    /// The window each app in use was last named by, by the app's key: its
    /// own "take control" control stands on that window (t-93286).
    panel_windows: BTreeMap<String, Value>,
    /// The process each app in use was last acted in as, by the app's key: an
    /// app whose process ended is no longer in use.
    pids: BTreeMap<String, i64>,
    /// The words agents named each app in use by, a word's key to its app's
    /// key: a look that names the app by one of them is a use of it
    /// ([`in_use_as`]).
    words: BTreeMap<String, String>,
}

/// What the helper's controls stand beside: the app the band leads with,
/// and every app in use, each with a control of its own.
type Presented = (Option<String>, Vec<String>);

fn presented(held: &Held) -> Presented {
    (
        held.share.panel_target().map(str::to_string),
        held.share.targets().map(str::to_string).collect(),
    )
}

#[cfg(not(test))]
static HELD: Mutex<Option<Held>> = Mutex::new(None);
#[cfg(not(test))]
static REQUIRED: RwLock<Option<Arc<Required>>> = RwLock::new(None);

/// Reads the current policy from the settings repository.
pub(crate) type Required = dyn Fn() -> bool + Send + Sync;

pub(crate) fn install_required(read: Box<Required>) {
    #[cfg(not(test))]
    {
        *REQUIRED
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::from(read));
    }
    #[cfg(test)]
    stand_in::REQUIRED.with(|held| *held.borrow_mut() = Some(read));
}

fn refresh_required() {
    #[cfg(test)]
    stand_in::REQUIRED.with(|read| {
        if let Some(read) = read.borrow().as_ref() {
            with_held(|held| held.share.set_required(read()));
        }
    });
    #[cfg(not(test))]
    {
        let read = REQUIRED
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(read) = read {
            let required = read();
            with_held(|held| held.share.set_required(required));
        }
    }
}
#[cfg(not(test))]
static ROAD: RwLock<Option<(Arc<Asker>, Arc<Notice>)>> = RwLock::new(None);

/// The window's clock for the share, in ms: monotonic, from its first read.
fn now_ms() -> u64 {
    #[cfg(not(test))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let start = START.get_or_init(std::time::Instant::now);
        u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
    #[cfg(test)]
    {
        stand_in::NOW.with(std::cell::Cell::get)
    }
}
#[cfg(test)]
thread_local! {
    static HELD: std::cell::RefCell<Held> = std::cell::RefCell::new(Held::default());
}

#[derive(Clone)]
struct Admitted {
    generation: u64,
    app: Option<String>,
    acts: bool,
    whole_screen: bool,
    /// The app in use a free look reads, by the app's own key: each step of
    /// the look is a use of it ([`in_use_as`]).
    looks_in: Option<String>,
    /// A desktop hand's act that names no app, let in while iPhone Mirroring
    /// runs: each of its steps may land on the mirrored phone
    /// ([`may_reach_a_mirrored_phone`]).
    mirrored: bool,
}

thread_local! {
    static ADMITTED: RefCell<Option<Admitted>> = const { RefCell::new(None) };
}

fn with_held<T>(touch: impl FnOnce(&mut Held) -> T) -> T {
    let tracked = |held: &mut Held| {
        let result = touch(held);
        let now = presented(held);
        if held.panel_share.0 != now || held.panel_share.1 != held.share.generation() {
            // A target change is a presentation change, not a hand-back. A
            // pending physical press takes control of every app in this generation.
            held.panel_revision += 1;
            if held.panel_share.1 != held.share.generation() || held.panel_first_revision == 0 {
                held.panel_first_revision = held.panel_revision;
            }
            held.panel_share = (now, held.share.generation());
        }
        result
    };
    #[cfg(not(test))]
    {
        tracked(
            HELD.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert_with(Held::default),
        )
    }
    #[cfg(test)]
    {
        HELD.with(|held| tracked(&mut held.borrow_mut()))
    }
}

/// While this lives, the command it was admitted for is held to the share's
/// generation it saw.
pub(crate) struct Scope {
    previous: Option<Admitted>,
}

impl Drop for Scope {
    fn drop(&mut self) {
        ADMITTED.with(|admitted| *admitted.borrow_mut() = self.previous.take());
    }
}

fn scope(generation: Option<Admitted>) -> Scope {
    Scope {
        previous: ADMITTED.with(|admitted| admitted.replace(generation)),
    }
}

/// An app as the share holds it: its key, the words for the card and the band,
/// and whether the helper could say which app it is.
struct Named {
    key: String,
    label: String,
    unread: bool,
    /// The process the helper said the word means, when it said.
    pid: Option<i64>,
}

impl Named {
    fn as_given(named: &str, unread: bool) -> Self {
        Self {
            key: app_key(named),
            label: named.to_string(),
            unread,
            pid: None,
        }
    }
}

/// The app a request reaches, and the words it named it by: its `--app`, or
/// the app its mark was pinned in.
fn reached(params: &Value) -> Option<Named> {
    let named = params
        .get("app")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            params.get("mark")?;
            let pinned = super::marks::pinned_click(params).ok()?;
            pinned.params.get("app")?.as_str().map(str::to_string)
        })?;
    Some(named_by(&named))
}

/// The share's app for a name an agent gave.
fn named_by(named: &str) -> Named {
    if let Some(key) = super::self_surface::own_app_key(named) {
        return Named {
            key,
            label: named.trim().to_string(),
            unread: false,
            pid: None,
        };
    }
    person_words_for(named.trim())
}

/// One app is one key whichever word names it, so the helper that will act says
/// which app the word means, by the rule it acts by. A round trip per act, not
/// remembered. Measured 11-03 on a copy of the helper's `listApps(named:)` with
/// its run loop turning, 20 apps running: a median of 5 ms (4.7 to 5.3 ms over
/// three runs of 200 calls, the slowest call 23 ms); the socket's part is
/// 0.01 ms. The act itself lists the apps once more to pick its lane, and this
/// one waits behind a desktop act in flight (the `desktop` lane). A cache would
/// save those 5 ms and could hold a name another app has taken since. It cannot
/// wait for a refusal: the slip this closes is one nothing refuses, an ended app
/// entered as a new name.
fn person_words_for(named: &str) -> Named {
    #[cfg(test)]
    if !super::test_helper::standing() {
        return Named::as_given(named, false);
    }
    let Ok(listed) = super::call("listApps", json!({ "named": named })) else {
        return Named::as_given(named, true);
    };
    let Some(app) = listed_app(&listed, named) else {
        return Named::as_given(named, false);
    };
    let Some(name) = app.get("name").and_then(Value::as_str) else {
        return Named::as_given(named, false);
    };
    Named {
        key: named_app_key(app.get("bundleId").and_then(Value::as_str), name),
        label: name.to_string(),
        unread: false,
        pid: app.get("pid").and_then(Value::as_i64),
    }
}

/// The row a name means. A provider that does not narrow the list by `named`
/// answers every app: then only a row it names exactly. A Flow's registration
/// reads the same answer by the same rule (`recipes::register`), so the app a
/// word is shared under and the app a Flow is bound to are one.
pub(super) fn listed_app<'a>(listed: &'a Value, named: &str) -> Option<&'a Value> {
    let rows = listed.get("apps")?.as_array()?;
    if listed.get("named").and_then(Value::as_bool) == Some(true) {
        return rows.first();
    }
    let pid = named
        .strip_prefix("pid:")
        .and_then(|pid| pid.parse::<i64>().ok());
    let wanted = app_key(named);
    rows.iter().find(|row| {
        pid.is_some_and(|pid| row.get("pid").and_then(Value::as_i64) == Some(pid))
            || ["name", "bundleId"].iter().any(|field| {
                row.get(*field)
                    .and_then(Value::as_str)
                    .is_some_and(|word| app_key(word) == wanted)
            })
    })
}

/// Whether a request looks at the whole screen rather than one app's window.
fn whole_screen(method: ComputerMethod, params: &Value) -> bool {
    let unnamed = ["app", "mark", "windowId"]
        .iter()
        .all(|key| params.get(*key).is_none());
    matches!(method, ComputerMethod::Screenshot | ComputerMethod::Zoom)
        || (unnamed && matches!(method, ComputerMethod::Observe | ComputerMethod::Watch))
}

/// Whether the app the share holds under `key` is iPhone Mirroring: by its
/// bundle identifier, the key the helper's row gives it under every word,
/// `pid:N` or mark that names it ([`named_app_key`]).
fn mirrors_a_phone(key: &str) -> bool {
    key == app_key(IPHONE_MIRRORING_APP)
}

/// Whether a desktop hand's act that names no app may land on a mirrored
/// phone: its points and keys go wherever the screen and the focus put them,
/// which while iPhone Mirroring runs may be the phone. Whether it runs is the
/// helper's row for the app, read as an act's app is read ([`listed_app`],
/// [`mirrors_a_phone`]); a list the helper could not give does not prove it
/// closed. An act that names its app is judged by that app.
fn may_reach_a_mirrored_phone(method: ComputerMethod, named: Option<&Named>) -> bool {
    if named.is_some() || !method.is_desktop_hand() {
        return false;
    }
    #[cfg(test)]
    if !super::test_helper::standing() {
        return false;
    }
    let Ok(listed) = super::call("listApps", json!({ "named": IPHONE_MIRRORING_APP })) else {
        return true;
    };
    listed_app(&listed, IPHONE_MIRRORING_APP).is_some_and(|app| {
        app.get("isRunning").and_then(Value::as_bool) == Some(true)
            && app.get("name").and_then(Value::as_str).is_some_and(|name| {
                mirrors_a_phone(&named_app_key(
                    app.get("bundleId").and_then(Value::as_str),
                    name,
                ))
            })
    })
}

/// An act let into iPhone Mirroring is input on a real phone, which may be one
/// paired with the window: the phones answer, approve and send work for nobody
/// until it has been quiet a while (`phone_link`). So is an act that names no
/// app and may land there (`mirrored`).
fn mark_mirrored_phone(acts: bool, app: Option<&str>, mirrored: bool) {
    if !acts || !(mirrored || app.is_some_and(mirrors_a_phone)) {
        return;
    }
    #[cfg(not(test))]
    crate::phone_link::mark_real_device_input();
    #[cfg(test)]
    stand_in::PHONE_INPUTS.with(|inputs| inputs.set(inputs.get() + 1));
}

/// Admit `method` with `params` under the share: ask the person when it is
/// the first act in an app, refuse what lies outside the shared window.
pub(crate) fn admit(method: ComputerMethod, params: &Value) -> Result<Scope, ComputerUseError> {
    if NEVER_HELD.contains(&method) {
        return Ok(scope(None));
    }
    let acts = method.acts();
    let screen = whole_screen(method, params);
    refresh_required();
    // A look goes unless the person holds it to what they handed over: only
    // then is it worth the helper's round trip to name its app.
    let held_to_the_share =
        with_held(|held| held.share.required() && held.share.target().is_some());
    let named = if acts {
        reached(params)
    } else {
        params.get("app").and_then(Value::as_str).map(|named| {
            if held_to_the_share {
                named_by(named)
            } else {
                Named::as_given(named.trim(), false)
            }
        })
    };
    // An act on a word the helper could not read would be entered under a key
    // of that word, and what the person ends there would not hold under the
    // app's other names. A helper that cannot list apps can hardly act either,
    // so refusing costs nothing.
    if acts && let Some(named) = named.as_ref().filter(|named| named.unread) {
        return Err(unread_name(&named.label));
    }
    // A free look is named by the agent's word alone, and it is a use of the
    // app it reads all the same.
    let looks_in = if acts || held_to_the_share {
        None
    } else {
        params
            .get("app")
            .and_then(Value::as_str)
            .and_then(|word| with_held(|held| in_use_as(held, word)))
    };
    loop {
        refresh_required();
        let before = with_held(|held| presented(held));
        let now = now_ms();
        let (left, gate, generation, after) = with_held(|held| {
            let left = let_go(held, now);
            let gate = held.share.gate(
                Reach {
                    app: named.as_ref().map(|named| named.key.as_str()),
                    acts,
                    whole_screen: screen,
                },
                now,
            );
            if matches!(gate, Gate::Go)
                && let Some(named) = named.as_ref()
                && held.share.targets().any(|target| target == named.key)
            {
                held.labels
                    .entry(named.key.clone())
                    .or_insert_with(|| named.label.clone());
                if let Some(pid) = named.pid {
                    held.pids.insert(named.key.clone(), pid);
                }
                if let Some(word) = params.get("app").and_then(Value::as_str) {
                    held.words.insert(app_key(word), named.key.clone());
                }
            }
            if matches!(gate, Gate::Go)
                && let Some(app) = looks_in.as_deref()
            {
                held.share.used(app, now);
            }
            (left, gate, held.share.generation(), presented(held))
        });
        // What left may be the app that waits for the person, which is none
        // of the apps in use: the band shows its line too.
        if left || before != after {
            tell();
        }
        match gate {
            Gate::Go => {
                if let Some(named) = named.as_ref().filter(|named| {
                    with_held(|held| held.share.targets().any(|target| target == named.key))
                }) {
                    let pinned = params
                        .get("mark")
                        .and_then(|_| super::marks::pinned_click(params).ok());
                    let selected = pinned
                        .as_ref()
                        .map(|pinned| &pinned.params)
                        .or_else(|| params.as_object());
                    let window = json!({"windowId": selected.and_then(|p| p.get("windowId")), "windowIndex": selected.and_then(|p| p.get("windowIndex"))});
                    let changed = with_held(|held| {
                        if held.panel_windows.get(&named.key) == Some(&window) {
                            return false;
                        }
                        held.panel_windows.insert(named.key.clone(), window);
                        true
                    });
                    if changed {
                        tell();
                    }
                }
                let mirrored = may_reach_a_mirrored_phone(method, named.as_ref());
                mark_mirrored_phone(
                    acts,
                    named.as_ref().map(|named| named.key.as_str()),
                    mirrored,
                );
                return Ok(scope(Some(Admitted {
                    generation,
                    app: named.as_ref().map(|named| named.key.clone()),
                    acts,
                    whole_screen: screen,
                    looks_in,
                    mirrored,
                })));
            }
            Gate::Refuse(refused) => return Err(refused),
            Gate::Ask(key) => {
                let label = named
                    .as_ref()
                    .map_or_else(|| key.clone(), |named| named.label.clone());
                let required = with_held(|held| held.share.required());
                let answer = match ask(&ShareAsk {
                    id: super::confirm::next_id(),
                    app: label.clone(),
                    timeout_ms: SHARE_ASK_MS,
                    required,
                }) {
                    Decision::Allowed => Answer::Shared,
                    Decision::Refused => Answer::Declined,
                    Decision::TimedOut => Answer::Silent,
                };
                let answered = with_held(|held| {
                    // A card may outlive the person's end or take-control.
                    // Its late answer cannot restore the share they ended.
                    if held.share.generation() != generation {
                        return false;
                    }
                    held.labels.insert(key.clone(), label);
                    held.share.answered(&key, answer, now_ms());
                    true
                });
                if !answered {
                    return Err(took_control());
                }
                tell();
            }
        }
    }
}

/// Whether the request this thread runs is still under the share it was
/// admitted to: refused once the person took control since, and otherwise
/// judged as admitting it now would be — outside the share the person made
/// since, or required sharing for an app they did not hand over. Judged
/// without moving the share (t-74826): a step in flight never takes it back
/// from the app the person handed over since.
pub(crate) fn ensure_current() -> Result<(), ComputerUseError> {
    let Some(admitted) = ADMITTED.with(|held| held.borrow().clone()) else {
        return Ok(());
    };
    refresh_required();
    let now = now_ms();
    let current = with_held(|held| {
        if held.share.generation() != admitted.generation {
            return Err(took_control());
        }
        let holds = held.share.still_holds(
            Reach {
                app: admitted.app.as_deref(),
                acts: admitted.acts,
                whole_screen: admitted.whole_screen,
            },
            now,
        );
        if holds.is_ok()
            && let Some(app) = admitted.looks_in.as_deref().or(admitted.app.as_deref())
        {
            held.share.used(app, now);
        }
        holds
    });
    if current.is_ok() {
        mark_mirrored_phone(admitted.acts, admitted.app.as_deref(), admitted.mirrored);
    }
    current
}

/// Let go of the apps whose use is over (`Share::lapse`): one whose process
/// ended, and where sharing is not required one nothing reached for a minute.
/// What the window kept for an app goes with it. Whether anything the band
/// shows left.
///
/// The minute does not run while the person is being asked something. A press
/// they are asked about waits for their answer up to two minutes and nothing
/// reaches its app meanwhile: allowed after the minute, it would go with its
/// app — and the band's take-control — gone from the band (t-109811). An app
/// that quit leaves all the same.
fn let_go(held: &mut Held, now: u64) -> bool {
    if person_is_asked() {
        let in_use: Vec<String> = held.share.targets().map(str::to_string).collect();
        for app in &in_use {
            held.share.used(app, now);
        }
    }
    let pids = &held.pids;
    let left = held
        .share
        .lapse(now, |app| pids.get(app).is_some_and(|pid| exited(*pid)));
    if left {
        let in_use: Vec<String> = held.share.targets().map(str::to_string).collect();
        let waits = held.share.waiting().map(str::to_string);
        let kept = |key: &String| in_use.contains(key) || waits.as_ref() == Some(key);
        held.labels.retain(|key, _| kept(key));
        held.panel_windows.retain(|key, _| in_use.contains(key));
        held.pids.retain(|key, _| in_use.contains(key));
        held.words.retain(|_, key| in_use.contains(key));
    }
    left
}

/// The app in use that `word` means, from what the window already holds of
/// the apps in use: the words agents named them by, their keys, the names the
/// helper gave them, their processes. An act holds its app by the bundle
/// identifier the helper names it by, and a free look — not worth the helper's
/// round trip — names it by the agent's word alone; without this a look moved
/// nothing, and an agent that only read for a minute lost its app from the
/// band (t-109811). Nothing is judged by it: a free look goes whatever it
/// names, so a word another app has taken since can only keep the first app
/// on the band a little longer.
fn in_use_as(held: &Held, word: &str) -> Option<String> {
    let wanted = app_key(word);
    let in_use = |key: &str| held.share.targets().any(|target| target == key);
    if let Some(key) = held.words.get(&wanted).filter(|key| in_use(key)) {
        return Some(key.clone());
    }
    let pid = wanted
        .strip_prefix("pid:")
        .and_then(|pid| pid.parse::<i64>().ok());
    held.share
        .targets()
        .find(|key| {
            *key == wanted
                || held
                    .labels
                    .get(*key)
                    .is_some_and(|label| app_key(label) == wanted)
                || pid.is_some_and(|pid| held.pids.get(*key) == Some(&pid))
        })
        .map(str::to_string)
}

/// The app in use that an answer names, by the app's key. A look at an app's
/// tree answers with the app whole, and its bundle identifier is its key. A
/// read of its text and a search of its elements answer with the name the
/// helper gave it and no more: then the one app in use that bears the name,
/// and none where two do.
fn in_use_named_by(held: &Held, app: &Value) -> Option<String> {
    if let Some(name) = app.as_str() {
        let wanted = app_key(name);
        let mut bearing = held.share.targets().filter(|key| {
            held.labels
                .get(*key)
                .is_some_and(|label| app_key(label) == wanted)
        });
        let key = bearing.next()?;
        return bearing.next().is_none().then(|| key.to_string());
    }
    let name = app.get("name")?.as_str()?;
    let key = named_app_key(app.get("bundleId").and_then(Value::as_str), name);
    held.share
        .targets()
        .any(|target| target == key)
        .then_some(key)
}

/// What a free look's answer says of the app it read. The helper names the
/// app in every look it answers, so where that app is in use the look is a
/// use of it under whatever word the agent gave, and the word names the app
/// from then on ([`in_use_as`]) — at no round trip. A word no act carried and
/// no name of the app's spells would otherwise never be matched: a mark's
/// press names no app at all, and `Notes` is `메모` on a Korean Mac
/// (t-109874). Nothing is judged by it.
pub(super) fn heard(answer: &Value) {
    let word = ADMITTED.with(|held| {
        let held = held.borrow();
        let admitted = held.as_ref()?;
        if admitted.acts || admitted.looks_in.is_some() {
            return None;
        }
        admitted.app.clone()
    });
    let Some(word) = word else { return };
    let Some(app) = answer
        .pointer("/snapshot/app")
        .or_else(|| answer.get("app"))
    else {
        return;
    };
    let now = now_ms();
    let tied = with_held(|held| {
        let key = in_use_named_by(held, app)?;
        held.share.used(&key, now);
        held.words.insert(word, key.clone());
        Some(key)
    });
    if let Some(key) = tied {
        ADMITTED.with(|held| {
            if let Some(admitted) = held.borrow_mut().as_mut() {
                admitted.looks_in = Some(key);
            }
        });
    }
}

/// Whether the person is being asked something now — a press's question, a
/// card, their own turn: the window's word, and in a test the test's, so no
/// test depends on a question another test has open.
fn person_is_asked() -> bool {
    #[cfg(test)]
    {
        stand_in::ASKING.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        super::confirm::asking()
    }
}

/// Whether the process `pid` has ended: the host's word, and in a test the
/// test's, so no test depends on which numbers this machine has given out.
fn exited(pid: i64) -> bool {
    #[cfg(test)]
    {
        stand_in::ENDED.with(|ended| ended.borrow().contains(&pid))
    }
    #[cfg(not(test))]
    {
        host_says_ended(pid)
    }
}

/// Whether the host says the process `pid` has ended. Only "no such process"
/// proves it: anything else is a process the host would not describe. Where
/// the host has no such question (Windows) nothing is proven, and an app
/// leaves by its quiet alone.
#[cfg(any(unix, not(test)))]
fn host_says_ended(pid: i64) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: probing with signal 0 sends nothing.
        pid > 0
            && unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Let go of what is over now, and tell the band when anything left. Whether
/// anything still stands that could be let go later.
pub(crate) fn lapse() -> bool {
    let now = now_ms();
    let (left, more) = with_held(|held| (let_go(held, now), held.share.may_lapse()));
    if left {
        tell();
    }
    more
}

/// How often the window looks for uses that are over, while any stands.
#[cfg(not(test))]
const LAPSE_LOOK: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the look for uses that are over is running.
#[cfg(not(test))]
static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Look for uses that are over for as long as any stands: one thread, begun
/// by the first telling of a use and ended by the look that finds none left.
#[cfg(not(test))]
fn look_for_lapses() {
    use std::sync::atomic::Ordering;

    if !with_held(|held| held.share.may_lapse()) || LOOKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let looking = std::thread::Builder::new()
        .name("computer-share-lapse".into())
        .spawn(|| {
            loop {
                std::thread::sleep(LAPSE_LOOK);
                if lapse() {
                    continue;
                }
                LOOKING.store(false, Ordering::Release);
                // A use told between that look and the store found the look
                // running and began none: this thread goes on for it.
                if !with_held(|held| held.share.may_lapse()) || LOOKING.swap(true, Ordering::AcqRel)
                {
                    return;
                }
            }
        });
    if looking.is_err() {
        LOOKING.store(false, Ordering::Release);
    }
}

/// The person takes control of the shared window.
pub(crate) fn take_control() {
    with_held(|held| held.share.take_back());
    tell();
}

/// The person hands the shared window back.
pub(crate) fn give_back() {
    with_held(|held| held.share.give_back());
    tell();
}

/// End the share the person saw on the band.
pub(crate) fn end(app: &str, generation: u64) -> Value {
    let ended = with_held(|held| {
        if !held.share.end(app, generation) {
            return false;
        }
        held.labels.clear();
        held.panel_windows.clear();
        held.pids.clear();
        held.words.clear();
        true
    });
    if ended {
        tell();
    }
    state()
}

/// The person hands over, from the band, the app that waits for them under
/// required sharing — no card. `app` is the key the band was told it by
/// (`waiting`), taken as it is. Whether it was the app that waits.
pub(crate) fn hand_over(app: &str) -> bool {
    let handed = with_held(|held| held.share.hand_over(app));
    if handed {
        tell();
    }
    handed
}

/// The share as the band paints it: the shared app's key and the words the
/// person knows it by, whether the person took control, and the app that
/// waits for them to hand it over.
pub(crate) fn state() -> Value {
    with_held(|held| {
        let target = held.share.panel_target();
        let waiting = held.share.waiting();
        // The band names every app in use; a press there acts on all of them.
        let label = target.map(|_| {
            held.share
                .targets()
                .map(|key| held.labels.get(key).map_or(key, String::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        });
        let window = |key: &str, field: &str| {
            held.panel_windows
                .get(key)
                .and_then(|window| window.get(field))
                .cloned()
        };
        // One "take control" control for every app in use, on its own window.
        let panels = held
            .share
            .targets()
            .map(|key| {
                json!({
                    "target": key,
                    "windowId": window(key, "windowId"),
                    "windowIndex": window(key, "windowIndex"),
                })
            })
            .collect::<Vec<_>>();
        json!({
            "target": target,
            "panels": panels,
            "label": label,
            "waiting": waiting,
            "waitingLabel": waiting.and_then(|key| held.labels.get(key)),
            "takenBack": held.share.taken_back(),
            "generation": held.share.generation(),
            "revision": held.panel_revision,
            "buttonLabel": held.panel_label,
            "windowId": target.and_then(|key| window(key, "windowId")),
            "windowIndex": target.and_then(|key| window(key, "windowIndex")),
        })
    })
}

/// Reuse the renderer's existing translated words on the native panel.
pub(crate) fn panel_label(label: Option<String>) {
    // This read command can carry only the existing catalog's control name.
    // A caller cannot rename the human control to an arbitrary instruction.
    const LABELS: [&str; 5] = [
        "제어권 가져오기",
        "Take control",
        "操作を取り戻す",
        "收回控制权",
        "Tomar el control",
    ];
    if let Some(label) = label.filter(|label| LABELS.contains(&label.as_str())) {
        with_held(|held| held.panel_label = label);
        #[cfg(all(target_os = "macos", not(test)))]
        super::macos::sync_share_panel(&state());
    }
}

/// A physical panel press survives target changes within the same generation.
/// A press from before a hand-back cannot take a new generation.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn hear_panel(answer: &Value) {
    let Some(panel) = answer.get("shareControl") else {
        return;
    };
    if panel.get("takenBack").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(revision) = panel.get("revision").and_then(Value::as_u64) else {
        return;
    };
    let took = with_held(|held| {
        if held.share.taken_back()
            || held.share.target().is_none()
            || panel.get("target").and_then(Value::as_str).is_none()
            || panel.get("generation").and_then(Value::as_u64) != Some(held.share.generation())
            || revision < held.panel_first_revision
            || revision > held.panel_revision
        {
            return false;
        }
        held.share.take_back();
        true
    });
    if took {
        tell();
    }
}

/// Hand the window's card and band to the share — at boot.
pub(crate) fn install(asker: Box<Asker>, notice: Box<Notice>) {
    #[cfg(not(test))]
    {
        *ROAD
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((Arc::from(asker), Arc::from(notice)));
    }
    #[cfg(test)]
    {
        let _ = (asker, notice);
    }
}

/// Ask the person about an app; with nobody to ask, the answer is silence and
/// the agent works as before.
fn ask(card: &ShareAsk) -> Decision {
    #[cfg(not(test))]
    {
        let road = ROAD
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        road.map_or(Decision::TimedOut, |(asker, _)| asker(card))
    }
    #[cfg(test)]
    {
        stand_in::ASKED
            .with(|asked| asked.borrow().clone())
            .map_or(Decision::TimedOut, |answer| answer(card))
    }
}

/// Tell the band what is shared now.
fn tell() {
    with_held(|held| held.panel_revision += 1);
    let said = state();
    #[cfg(all(target_os = "macos", not(test)))]
    {
        super::macos::sync_share_panel(&said);
    }
    #[cfg(not(test))]
    {
        let road = ROAD
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some((_, notice)) = road {
            notice(&said);
        }
        look_for_lapses();
    }
    #[cfg(test)]
    {
        stand_in::NOTICES.with(|notices| notices.borrow_mut().push(said));
    }
}

#[cfg(test)]
pub(crate) mod stand_in {
    use std::cell::RefCell;
    use std::rc::Rc;

    use serde_json::Value;

    use super::{Decision, Required, ShareAsk};

    /// The person, as a test answers for them.
    pub(super) type Person = Rc<dyn Fn(&ShareAsk) -> Decision>;

    thread_local! {
        pub(super) static REQUIRED: RefCell<Option<Box<Required>>> = const { RefCell::new(None) };
        pub(super) static ASKED: RefCell<Option<Person>> = const { RefCell::new(None) };
        pub(super) static NOTICES: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
        pub(super) static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        /// The processes a test says have ended: none until it says.
        pub(super) static ENDED: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
        /// Whether a test says the person is being asked something.
        pub(super) static ASKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// How many times this thread let an act into iPhone Mirroring.
        pub(super) static PHONE_INPUTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// On this thread the person is, or is no longer, being asked something.
    pub(crate) fn asking(asked: bool) {
        ASKING.with(|asking| asking.set(asked));
    }

    /// On this thread the processes in `pids` have ended and every other runs.
    pub(crate) fn ended(pids: &[i64]) {
        ENDED.with(|ended| *ended.borrow_mut() = pids.to_vec());
    }

    /// Move this thread's share clock on by `ms`.
    pub(crate) fn advance(ms: u64) {
        NOW.with(|now| now.set(now.get() + ms));
    }

    /// The person stood in on this thread: answers every card with `answer`
    /// and counts the cards.
    pub(crate) struct Standing(());

    impl Drop for Standing {
        fn drop(&mut self) {
            ASKED.with(|asked| asked.borrow_mut().take());
            REQUIRED.with(|read| read.borrow_mut().take());
            NOTICES.with(|notices| notices.borrow_mut().clear());
            ENDED.with(|ended| ended.borrow_mut().clear());
            ASKING.with(|asking| asking.set(false));
            PHONE_INPUTS.with(|inputs| inputs.set(0));
        }
    }

    pub(crate) fn stand(answer: impl Fn(&ShareAsk) -> Decision + 'static) -> Standing {
        ASKED.with(|asked| *asked.borrow_mut() = Some(Rc::new(answer)));
        Standing(())
    }

    /// What the band was told so far on this thread.
    pub(crate) fn notices() -> Vec<Value> {
        NOTICES.with(|notices| notices.borrow().clone())
    }

    /// How many times this thread let an act into iPhone Mirroring, where the
    /// window marks a real device's input for the phones.
    pub(crate) fn phone_inputs() -> u32 {
        PHONE_INPUTS.with(std::cell::Cell::get)
    }
}

#[cfg(test)]
mod tests;
