//! A real iPhone, driven from inside it (t-90894): the verbs of the simulator's
//! road, carried by WebDriverAgent over the tunnel the Mac keeps to the phone, so
//! no Mac pointer, front app or clipboard is used, and two agents on two devices do
//! not meet.
//!
//! The words, pins and readers are `zerocode_core::agent_emulator::real_phone`'s.
//! Here is what runs them: [`runner`] the process, [`client`] its HTTP, [`supply`]
//! the build, this file the verbs and the person's say.
//!
//! - One phone takes one verb at a time, first come first served: a verb holds its
//!   phone's gate from the lock check to its answer. Nothing else is shared, so
//!   phones, simulators and desktop agents run side by side.
//! - Every verb asks the lock first, in one place (`driven`): the phone itself
//!   through `devicectl` while no runner is up, so a locked phone is not made to
//!   fail a start for tens of seconds (t-93254), and only the runner once one
//!   stands — its answer takes about 2 ms, `devicectl`'s 333–1,477 ms (검수
//!   t-93358). A locked phone is refused with the road that is open now; nothing
//!   here unlocks one, and nothing waits for a person.
//! - A press by number or by position waits for the screen it led to, as a
//!   simulator's does, and answers how it settled; a click's preview is then a look
//!   to press by, so a step is one call.
//! - The road stays off until the person's answer on the window's card. That answer
//!   is sealed with a key in the Keychain, so a line typed into the settings file
//!   (which an agent can reach) does not turn it on.

mod client;
mod runner;
mod supply;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tauri::Manager as _;
use zerocode_core::agent_emulator::real_android::{
    SEAL_TEAM as ANDROID_SEAL_TEAM, is_android_phone,
};
use zerocode_core::agent_emulator::real_phone::{
    self as words, CheckItem, IDLE_STOP_MINUTES, LANDED_KEY, LANDED_UNCONFIRMED, LockedRoads,
    MAC_POINTER_KEY, PHONE_LOCK_UNREAD, PHONE_LOCKED, PHONE_NOT_ALLOWED, PHONE_NOT_INSTALLED,
    PHONE_SECURE_FIELD, PHONE_UNREACHABLE, PhoneFacts, RESTART_BACKOFF_SECS, ROAD_KEY, ROAD_WDA,
    RunnerFailure, Team,
};
use zerocode_core::computer_use_protocol::{ProviderError, error_code};

use self::client::{CallError, Wda};
use self::runner::{Life, NotUp};
use super::marks::{Pressed, Proof, Settle, Settled, Settling, Snapshot, shape};
use crate::credential_store::VerifiedSecretStore;
use zerocode_core::computer_use_protocol::marks::ElementFace;

/// How long a call waits for a runner that is not up. A start with nothing to build
/// took 14.5 s on a simulator and can take far longer with a phone's install in it.
const START_WAIT: Duration = Duration::from_secs(120);
/// How long a person is given to answer the card; past it nothing is on.
pub(super) const CARD_WAIT_MS: u64 = 180_000;
/// Longest a build may take; a first build took 226 s at a low priority.
const BUILD_CAP: Duration = Duration::from_secs(20 * 60);
const GIT_CAP: Duration = Duration::from_secs(120);
const TOOL_OUTPUT_BYTES: usize = 256 * 1024;
const SEAL_SERVICE: &str = "dev.zerocode.real-phone";
const SEAL_ACCOUNT: &str = "consent-seal";
/// The folder under the window's data that holds what this road builds.
const DATA_DIR: &str = "real-phone";
/// A signature with fewer days than this left is called bad before the person goes.
const SIGNATURE_DAYS_FLOOR: i64 = 2;
/// How long `devicectl` may take to say whether a phone is locked before the lock
/// is called unread and the runner is asked instead.
const LOCK_READ_SECS: u64 = 5;
/// How long `devicectl device info apps` may take before timing out.
const APPS_READ_SECS: u64 = 20;
const APPS_WAIT: Duration = Duration::from_secs(APPS_READ_SECS + 2);
/// How long an installed-apps listing is cached per device handle in memory.
const APP_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Maximum number of app rows returned by `list_apps`.
const APPS_MAX: usize = 40;
/// Pause after WDA activates an app so the foreground transition finishes.
const LAUNCH_SETTLE_WAIT: Duration = Duration::from_millis(350);
/// The longest a verb waits on `devicectl` before a runner stands — to find the
/// phone and to hear its lock (t-93450 항목 8). A warm answer took 0.15–0.2 s; the
/// first one after the window started took 15.67 s (2026-11-04). Past this the
/// answer is the closed one, nothing is pressed, and the ask goes on behind it, so
/// the next verb finds `devicectl` warm.
const DEVICECTL_WAIT: Duration = Duration::from_secs(3);

// ---- The person's say -----------------------------------------------------

/// The Keychain key that seals the person's answers. The settings file holds only
/// the seal of each answer; an agent can write that file, and cannot read this key
/// without the Keychain asking the person.
pub(crate) struct Seal {
    store: VerifiedSecretStore,
    key: Mutex<Option<String>>,
}

fn is_valid_key(key: &str) -> bool {
    uuid::Uuid::parse_str(key).is_ok_and(|parsed| parsed.to_string() == key)
}

fn is_seal_tag(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn has_candidate_consent_tags(document: &SettingsDocument) -> bool {
    document
        .emulator_real_phone_consent
        .values()
        .any(|stored| is_seal_tag(stored))
}

fn has_existing_signed_consent(document: &SettingsDocument) -> bool {
    has_candidate_consent_tags(document) || is_seal_tag(&document.emulator_real_phone_unattended)
}

impl Seal {
    #[cfg(all(test, unix))]
    pub(super) fn with_store(store: Arc<dyn crate::credential_store::SecretStore>) -> Self {
        Self {
            store: VerifiedSecretStore::with_store(store),
            key: Mutex::new(None),
        }
    }

    fn cached_key(&self) -> Option<String> {
        self.key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn read_existing_key(&self) -> Option<String> {
        let mut key = self
            .key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if key.is_none()
            && let Ok(read) = self.store.read(SEAL_ACCOUNT)
            && is_valid_key(read.as_str())
        {
            *key = Some(read.as_str().to_string());
        }
        key.clone()
    }

    fn key_for_confirmed_grant(&self, document: &SettingsDocument) -> Option<String> {
        let mut key = self
            .key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if key.is_none() {
            match self.store.read(SEAL_ACCOUNT) {
                Ok(read) if is_valid_key(read.as_str()) => {
                    *key = Some(read.as_str().to_string());
                }
                Err(crate::credential_store::VerifiedSecretError::Missing)
                    if !has_existing_signed_consent(document) =>
                {
                    let fresh = uuid::Uuid::new_v4().to_string();
                    if self
                        .store
                        .write(SEAL_ACCOUNT, zeroize::Zeroizing::new(fresh.clone()))
                        .is_ok()
                    {
                        *key = Some(fresh);
                    }
                }
                Ok(_) | Err(_) => {}
            }
        }
        key.clone()
    }

    fn digest_tag(key: &str, what: &str, team: &str, handle: &str) -> String {
        let digest = Sha256::digest(format!("{key}\0{what}\0{team}\0{handle}").as_bytes());
        digest.iter().fold(String::new(), |mut hex, byte| {
            hex.push_str(&format!("{byte:02x}"));
            hex
        })
    }

    fn tag(&self, what: &str, team: &str, handle: &str) -> Option<String> {
        let key = self.cached_key()?;
        Some(Self::digest_tag(&key, what, team, handle))
    }

    /// What is stored for the person's answer about one phone ([`ALL_PHONES`] for
    /// unattended use), using only the already-loaded in-memory seal key.
    pub(crate) fn sealed(&self, what: Said, team: &str, handle: &str) -> Option<String> {
        if team.is_empty() {
            return None;
        }
        self.tag(what.word(), team, handle)
    }

    /// Whether a stored answer is one this window sealed, for this team and phone.
    /// Uses only an already-loaded in-memory key and never triggers a Keychain read.
    pub(crate) fn holds(&self, what: Said, team: &str, handle: &str, stored: &str) -> bool {
        !stored.is_empty()
            && !team.is_empty()
            && self.tag(what.word(), team, handle).as_deref() == Some(stored)
    }

    /// Whether the person allowed this phone (검수 t-91811 P1-2): an answer is about
    /// the one phone the card named, never every phone of its team. Uses only the
    /// already-cached in-memory key.
    pub(crate) fn allows(&self, document: &SettingsDocument, handle: &str) -> bool {
        document
            .emulator_real_phone_consent
            .get(handle)
            .is_some_and(|stored| {
                self.holds(Said::Allowed, team_of(document, handle), handle, stored)
            })
    }

    /// The word unattended use is sealed under: the iPhones' signing team, or the
    /// Android phones' word while no iPhone was allowed (t-93824).
    pub(crate) fn unattended_team<'a>(&self, document: &'a SettingsDocument) -> &'a str {
        if document.emulator_real_phone_team.is_empty() {
            ANDROID_SEAL_TEAM
        } else {
            &document.emulator_real_phone_team
        }
    }

    /// How many phones the person's answers stand for, from the cached seal key.
    pub(crate) fn allowed_phones(&self, document: &SettingsDocument) -> usize {
        document
            .emulator_real_phone_consent
            .keys()
            .filter(|handle| self.allows(document, handle))
            .count()
    }

    /// Whether unattended use stands: over at least one allowed phone, from the
    /// cached seal key.
    pub(crate) fn unattended(&self, document: &SettingsDocument) -> bool {
        !document.emulator_real_phone_unattended.is_empty()
            && self.allowed_phones(document) > 0
            && self.holds(
                Said::Unattended,
                self.unattended_team(document),
                ALL_PHONES,
                &document.emulator_real_phone_unattended,
            )
    }

    /// What the person's answers about real phones say now, using only the
    /// already-cached in-memory seal key; never reads the Keychain.
    pub(crate) fn said(&self, document: &SettingsDocument) -> Value {
        json!({
            "allowedPhones": self.allowed_phones(document),
            "unattended": self.unattended(document),
        })
    }

    /// Explicit visible settings arrival: when candidate sealed consent grants
    /// exist and no key is cached yet, reads the existing Keychain key at most
    /// once (never minting) so saved iOS, Android and unattended grants recover.
    pub(crate) fn said_restoring(&self, document: &SettingsDocument) -> Value {
        if self.cached_key().is_none() && has_candidate_consent_tags(document) {
            let _ = self.read_existing_key();
        }
        self.said(document)
    }

    /// Whether `phone-install` must put the card to the person: no answer stands for
    /// this phone, or it was about another team.
    fn card_needed(&self, document: &SettingsDocument, team: &str, handle: &str) -> bool {
        document.emulator_real_phone_team != team || !self.allows(document, handle)
    }

    /// Write the person's answer for this phone. An answer about another team
    /// takes back every earlier iPhone's, and unattended use with them; an Android
    /// phone's answer is about no team and stands.
    fn allow(
        &self,
        document: &mut SettingsDocument,
        team: &str,
        handle: &str,
    ) -> Result<(), String> {
        if team.is_empty() {
            return Err("the signing team was empty, so nothing was turned on".to_string());
        }
        let key = self
            .key_for_confirmed_grant(document)
            .ok_or("the Keychain would not keep the answer, so nothing was turned on")?;
        let tag = Self::digest_tag(&key, Said::Allowed.word(), team, handle);
        if document.emulator_real_phone_team != team {
            document
                .emulator_real_phone_consent
                .retain(|handle, _| is_android_phone(handle));
            document.emulator_real_phone_unattended = String::new();
            document.emulator_real_phone_team = team.to_string();
        }
        document
            .emulator_real_phone_consent
            .insert(handle.to_string(), tag);
        Ok(())
    }

    /// Write the person's answer for one Android phone (t-93824), sealed under
    /// [`ANDROID_SEAL_TEAM`]: it touches no iPhone's answer.
    pub(super) fn allow_android(
        &self,
        document: &mut SettingsDocument,
        handle: &str,
    ) -> Result<(), String> {
        let key = self
            .key_for_confirmed_grant(document)
            .ok_or("the Keychain would not keep the answer, so nothing was turned on")?;
        let tag = Self::digest_tag(&key, Said::Allowed.word(), ANDROID_SEAL_TEAM, handle);
        document
            .emulator_real_phone_consent
            .insert(handle.to_string(), tag);
        Ok(())
    }
}

/// What a phone's answer is sealed under: its signing team, or for an Android
/// phone the word that stands for none.
fn team_of<'a>(document: &'a SettingsDocument, handle: &str) -> &'a str {
    if is_android_phone(handle) {
        ANDROID_SEAL_TEAM
    } else {
        &document.emulator_real_phone_team
    }
}

/// The handle unattended use is sealed with: one switch for every allowed phone.
pub(crate) const ALL_PHONES: &str = "";

use crate::settings_runtime::SettingsDocument;

/// What a person can say about this road.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    Allowed,
    Unattended,
}

impl Said {
    const fn word(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Unattended => "unattended",
        }
    }
}

/// The window's seal.
pub(crate) fn seal() -> &'static Seal {
    static SEAL: OnceLock<Seal> = OnceLock::new();
    SEAL.get_or_init(|| Seal {
        store: VerifiedSecretStore::new(SEAL_SERVICE),
        key: Mutex::new(None),
    })
}

pub(super) fn document() -> Option<SettingsDocument> {
    let app = super::WINDOW.get()?;
    Some(
        crate::settings_runtime::load_settings_resilient(app.state::<crate::AppState>().settings())
            .document,
    )
}

/// The team the person allowed this phone under, when they have.
fn allowed_team(handle: &str) -> Option<String> {
    let document = document()?;
    seal()
        .allows(&document, handle)
        .then_some(document.emulator_real_phone_team)
}

/// Whether the person allowed this phone now, an iPhone or an Android phone.
pub(crate) fn allowed_now(handle: &str) -> bool {
    document().is_some_and(|document| seal().allows(&document, handle))
}

fn unattended_now() -> bool {
    document().is_some_and(|document| seal().unattended(&document))
}

/// What the settings page paints (검수 t-91811 P3-5): what the seals say, not
/// whether a value stands in the file. Passive syncs stay cached-only; only
/// deliberate visible arrival (`restore`) may read an existing Keychain key.
pub(crate) fn said_now(document: &SettingsDocument, restore: bool) -> Value {
    if restore {
        seal().said_restoring(document)
    } else {
        seal().said(document)
    }
}

fn data_root() -> Option<PathBuf> {
    let app = super::WINDOW.get()?;
    Some(
        app.state::<crate::AppState>()
            .local_data_root()
            .join(DATA_DIR),
    )
}

fn phone_dir(handle: &str) -> Option<PathBuf> {
    Some(data_root()?.join(handle))
}

// ---- One phone ------------------------------------------------------------

/// What a phone's road needs of the machine: real on a real phone, written by a
/// test on a fake runner or a simulator.
trait Road: Send + Sync {
    /// The person's answer and whether a build stands.
    fn allowed(&self) -> bool;
    fn installed(&self) -> bool;
    /// The runner's HTTP base, read now.
    fn base(&self) -> Result<String, String>;
    fn locked_roads(&self) -> LockedRoads;
    /// Whether the phone itself says it is locked, read without a runner; `None`
    /// when it did not say.
    fn locked_now(&self) -> Option<bool>;
    /// How long a verb waits for [`Road::locked_now`].
    fn lock_wait(&self) -> Duration {
        DEVICECTL_WAIT
    }
    /// Hardware identifier for `devicectl` queries when this road drives a real phone.
    fn udid(&self) -> Option<&str> {
        None
    }
}

pub(super) struct Phone {
    handle: String,
    road: Arc<dyn Road>,
    life: Arc<Life>,
    gate: Arc<tokio::sync::Mutex<Wda>>,
}

static PHONES: Mutex<Option<HashMap<String, Arc<Phone>>>> = Mutex::new(None);

fn phones() -> std::sync::MutexGuard<'static, Option<HashMap<String, Arc<Phone>>>> {
    PHONES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A phone that is up to its own road, known by its id from now on.
fn register(handle: &str, road: Arc<dyn Road>, life: Arc<Life>) -> Result<(), String> {
    let phone = Arc::new(Phone {
        handle: handle.to_string(),
        road,
        life,
        gate: Arc::new(tokio::sync::Mutex::new(Wda::new()?)),
    });
    phones()
        .get_or_insert_with(HashMap::new)
        .insert(handle.to_string(), phone);
    Ok(())
}

/// A real phone's road: `devicectl` for its address, the settings for the person's
/// answer, the build in the window's data.
struct RealRoad {
    handle: String,
    /// The hardware identifier `devicectl` takes; it goes no further than the
    /// window's own processes.
    udid: String,
    life: Arc<Life>,
}

impl Road for RealRoad {
    fn allowed(&self) -> bool {
        allowed_team(&self.handle).is_some()
    }

    fn installed(&self) -> bool {
        phone_dir(&self.handle).is_some_and(|dir| supply::xctestrun_in(&dir).is_some())
    }

    /// Where this phone's own runner said it listens (검수 t-91811 P3-4): not a
    /// fixed port, where another WebDriverAgent on the phone could answer.
    fn base(&self) -> Result<String, String> {
        self.life.announced().ok_or_else(|| {
            format!(
                "{PHONE_UNREACHABLE}: the phone's runner did not say where it listens; the next call starts it again."
            )
        })
    }

    fn locked_roads(&self) -> LockedRoads {
        locked_roads_now()
    }

    fn locked_now(&self) -> Option<bool> {
        read_lock(&self.udid)
    }

    fn udid(&self) -> Option<&str> {
        Some(&self.udid)
    }
}

/// `devicectl device info lockState`: the phone's own word on its lock, with no
/// runner and no test session.
fn read_lock(udid: &str) -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        let directory = super::scratch_directory();
        std::fs::create_dir_all(&directory).ok()?;
        let file = directory.join(format!("devicectl-lock-{}.json", uuid::Uuid::new_v4()));
        let mut command = super::ios::devicectl_command();
        command
            .args(["device", "info", "lockState", "--quiet", "--timeout"])
            .arg(LOCK_READ_SECS.to_string())
            .arg("--device")
            .arg(udid)
            .arg("--json-output")
            .arg(&file);
        let ran = super::process::run_bounded(
            command,
            Duration::from_secs(LOCK_READ_SECS + 1),
            TOOL_OUTPUT_BYTES,
        )
        .and_then(|out| out.ensure_success("devicectl"));
        let text = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        ran.ok()?;
        words::locked_in_devicectl(&text.ok()?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (udid, LOCK_READ_SECS);
        None
    }
}

fn locked_roads_now() -> LockedRoads {
    let shared_desktop = super::WINDOW.get().is_some_and(|app| {
        crate::settings_runtime::computer_input_policy(app.state::<crate::AppState>().settings())
            == zerocode_core::computer_use_protocol::execution::InputPolicy::SharedDesktop
    });
    LockedRoads {
        mirroring_installed: Path::new("/System/Applications/iPhone Mirroring.app").exists(),
        mirroring_running: crate::proc::quiet_command("/usr/bin/pgrep")
            .args(["-x", "iPhone Mirroring"])
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        shared_desktop,
    }
}

/// Every iPhone and iPad as `devicectl` sees them now.
fn read_phones() -> Result<Vec<PhoneFacts>, String> {
    #[cfg(target_os = "macos")]
    {
        let directory = super::scratch_directory();
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let file = directory.join(format!("devicectl-{}.json", uuid::Uuid::new_v4()));
        let mut command = super::ios::devicectl_command();
        command
            .args([
                "list",
                "devices",
                "--quiet",
                "--timeout",
                "8",
                "--json-output",
            ])
            .arg(&file);
        let ran = super::process::run_bounded(command, GIT_CAP, TOOL_OUTPUT_BYTES)
            .and_then(|out| out.ensure_success("devicectl"));
        let text = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        ran.map_err(|_| "Xcode's devicectl did not answer".to_string())?;
        Ok(words::phones_in_devicectl(
            &text.map_err(|error| error.to_string())?,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    Err("a real iPhone can be driven from a Mac only".to_string())
}

fn read_phone(handle: &str) -> Result<PhoneFacts, String> {
    read_phones()?
        .into_iter()
        .find(|phone| phone.handle == handle)
        .ok_or_else(|| format!("no phone {handle} is known to this Mac; run list"))
}

/// The phone with this id, made known on first use.
fn phone(handle: &str) -> Result<Arc<Phone>, ProviderError> {
    if let Some(known) = phones()
        .as_ref()
        .and_then(|known| known.get(handle))
        .cloned()
    {
        return Ok(known);
    }
    let facts = read_phone(handle).map_err(ProviderError::invalid_argument)?;
    let udid = facts.udid;
    let road_udid = udid.clone();
    let dir_handle = handle.to_string();
    // Each start reads the tunnel's address now: the runner listens on it alone.
    let spawn: runner::Spawn = Arc::new(move || {
        let plan = phone_dir(&dir_handle)
            .and_then(|dir| supply::xctestrun_in(&dir))
            .ok_or_else(|| std::io::Error::other("no build stands"))?;
        let address = read_phone(&dir_handle).ok().and_then(|facts| facts.address);
        let child =
            runner::sealed_runner(runner_command(&plan, &udid, address.as_deref())?).spawn()?;
        Ok(runner::Started {
            child,
            bound: address.unwrap_or_default(),
        })
    });
    let unattended_handle = handle.to_string();
    let life = Life::new(
        spawn,
        Arc::new(move || unattended_now() && allowed_now(&unattended_handle)),
        Duration::from_secs(IDLE_STOP_MINUTES * 60),
        RESTART_BACKOFF_SECS
            .iter()
            .map(|secs| Duration::from_secs(*secs))
            .collect(),
    );
    let road = Arc::new(RealRoad {
        handle: handle.to_string(),
        udid: road_udid,
        life: Arc::clone(&life),
    });
    register(handle, road, life).map_err(super::marks::backend_error)?;
    phones()
        .as_ref()
        .and_then(|known| known.get(handle))
        .cloned()
        .ok_or_else(|| ProviderError::invalid_argument("the phone did not stay known"))
}

/// The command that runs a built plan on one phone, bound to `address`: the tunnel
/// the Mac keeps to it (검수 t-91811 P1-1). Without an address there is no runner,
/// rather than one on every network the phone has.
fn runner_command(
    plan: &Path,
    udid: &str,
    address: Option<&str>,
) -> std::io::Result<std::process::Command> {
    let address = address
        .filter(|address| !address.is_empty())
        .ok_or_else(|| {
            std::io::Error::new(runner::NO_TUNNEL, "the Mac has no tunnel to the phone")
        })?;
    let mut args = vec!["xcodebuild".to_string()];
    args.extend(supply::run_args(plan, udid));
    let mut command = runner::watched("/usr/bin/xcrun", &args);
    command.env(words::RUNNER_BIND_ENV, address);
    Ok(command)
}

/// Everything standing ends with the window, runners and builds alike: their pipes
/// close, each shell ends its `xcodebuild`, and nothing here waits for that.
pub(super) fn stop_all() {
    if let Some(known) = phones().as_ref() {
        for phone in known.values() {
            phone.life.stop();
        }
    }
    stop_builds();
}

// ---- Before any verb --------------------------------------------------------

fn phone_error(code: &str, sentence: impl Into<String>) -> ProviderError {
    ProviderError::new(code, sentence.into())
}

async fn on_a_worker<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ProviderError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(super::marks::backend_error)
}

/// `work` on a worker, waited for at most `wait`; past it the closed answer
/// `unanswered` makes, and nothing pressed. The work itself goes on behind it.
async fn within<T: Send + 'static>(
    wait: Duration,
    unanswered: impl FnOnce(Duration) -> ProviderError,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ProviderError> {
    tokio::time::timeout(wait, on_a_worker(work))
        .await
        .unwrap_or_else(|_| Err(unanswered(wait)))
}

/// The lock not judged in time ([`within`]).
fn lock_unread(wait: Duration) -> ProviderError {
    phone_error(PHONE_LOCK_UNREAD, words::lock_unread_sentence(wait))
}

/// The phone not found in time (검수 t-93698 P3): the Mac is still looking, and no
/// lock was asked.
fn not_found_yet(wait: Duration) -> ProviderError {
    phone_error(
        PHONE_UNREACHABLE,
        format!(
            "{PHONE_UNREACHABLE}: the Mac did not find this phone within {} s; nothing was pressed. The search goes on: ask again.",
            wait.as_secs_f64()
        ),
    )
}

fn call_error(error: CallError) -> ProviderError {
    match error {
        CallError::Transport(why) => phone_error(
            PHONE_UNREACHABLE,
            format!(
                "{PHONE_UNREACHABLE}: the phone's runner stopped answering ({why}); the next call starts it again. If this was a press, it may or may not have landed: look before pressing again."
            ),
        ),
        CallError::NoSession => phone_error(PHONE_UNREACHABLE, "the runner has no session"),
        CallError::Refused { status, word } => ProviderError::new(
            "emulator_error",
            format!("the phone's runner refused this ({status} {word})"),
        ),
        CallError::Ended => crate::computer_use::ended_before_input(),
    }
}

async fn locked_error(phone: &Phone) -> ProviderError {
    let road = Arc::clone(&phone.road);
    let roads = on_a_worker(move || road.locked_roads()).await;
    phone_error(
        PHONE_LOCKED,
        words::locked_sentence(roads.unwrap_or(LockedRoads {
            mirroring_installed: false,
            mirroring_running: false,
            shared_desktop: false,
        })),
    )
}

async fn up(phone: &Phone) -> Result<(), ProviderError> {
    let life = Arc::clone(&phone.life);
    let road = Arc::clone(&phone.road);
    match on_a_worker(move || life.ensure_up(START_WAIT, &|| road.allowed())).await? {
        Ok(()) => Ok(()),
        Err(NotUp::NotAllowed) => Err(phone_error(
            PHONE_NOT_ALLOWED,
            words::not_allowed_sentence(&phone.handle),
        )),
        Err(NotUp::Failed(RunnerFailure::Locked)) => Err(locked_error(phone).await),
        Err(NotUp::Failed(failure)) => Err(phone_error(
            PHONE_UNREACHABLE,
            format!(
                "{PHONE_UNREACHABLE}: {}.",
                words::runner_failure_said(failure)
            ),
        )),
        Err(NotUp::TimedOut) => Err(phone_error(
            PHONE_UNREACHABLE,
            format!(
                "{PHONE_UNREACHABLE}: the runner did not come up in {} s; ask again.",
                START_WAIT.as_secs()
            ),
        )),
        Err(NotUp::NoTunnel) => Err(phone_error(
            PHONE_UNREACHABLE,
            format!(
                "{PHONE_UNREACHABLE}: the Mac has no tunnel to the phone now, so no runner was started. Check the cable or the network; the next call tries again."
            ),
        )),
        Err(NotUp::CouldNotStart) => Err(phone_error(
            PHONE_NOT_INSTALLED,
            format!(
                "{PHONE_NOT_INSTALLED}: no build stands for this phone; run phone-install --device {}.",
                phone.handle
            ),
        )),
    }
}

/// Refused when the phone itself says it is locked; a lock it did not say refuses
/// nothing. Asked only while no runner stands: a standing runner answers the lock
/// itself in about 2 ms (검수 t-93358).
async fn refuse_if_locked(phone: &Phone) -> Result<(), ProviderError> {
    let road = Arc::clone(&phone.road);
    match within(phone.road.lock_wait(), lock_unread, move || {
        road.locked_now()
    })
    .await?
    {
        Some(true) => Err(locked_error(phone).await),
        _ => Ok(()),
    }
}

/// A verb's first steps, in this order: the person's answer, a build, the phone's
/// own gate, the phone's own lock while no runner is up, the runner, the runner's
/// lock. A tunnel that moved is read again, and a runner that does not answer is
/// started again, once each.
async fn driven(
    handle: &str,
) -> Result<(Arc<Phone>, tokio::sync::OwnedMutexGuard<Wda>), ProviderError> {
    let found = handle.to_string();
    let phone = within(DEVICECTL_WAIT, not_found_yet, move || phone(&found)).await??;
    let road = Arc::clone(&phone.road);
    let (allowed, installed) = on_a_worker(move || (road.allowed(), road.installed())).await?;
    if !allowed {
        return Err(phone_error(
            PHONE_NOT_ALLOWED,
            words::not_allowed_sentence(handle),
        ));
    }
    if !installed {
        return Err(phone_error(
            PHONE_NOT_INSTALLED,
            format!(
                "{PHONE_NOT_INSTALLED}: the person allowed this road and no build stands; run phone-install --device {handle}."
            ),
        ));
    }
    let mut wda = Arc::clone(&phone.gate).lock_owned().await;
    phone.life.touch();
    // A start on a locked phone fails after 20 s; the phone says so in a second.
    if phone.life.phase() != runner::Phase::Up {
        refuse_if_locked(&phone).await?;
    }
    for attempt in 0..3 {
        up(&phone).await?;
        // Read each time: a runner that came back may listen somewhere else, and a
        // session of the old one means nothing to it.
        let road = Arc::clone(&phone.road);
        match on_a_worker(move || road.base()).await? {
            Ok(base) if wda.base.as_deref() == Some(base.as_str()) => {}
            Ok(base) => {
                wda.forget();
                wda.base = Some(base);
            }
            Err(why) => return Err(phone_error(PHONE_UNREACHABLE, why)),
        }
        match wda.locked().await {
            Ok(true) => return Err(locked_error(&phone).await),
            Ok(false) => return Ok((phone, wda)),
            Err(CallError::Transport(_)) if attempt == 0 => wda.forget(),
            Err(CallError::Transport(_)) if attempt == 1 => {
                wda.forget();
                let life = Arc::clone(&phone.life);
                on_a_worker(move || life.stop_and_wait()).await?;
            }
            Err(other) => return Err(call_error(other)),
        }
    }
    Err(phone_error(
        PHONE_UNREACHABLE,
        format!(
            "{PHONE_UNREACHABLE}: the phone's runner would not answer; check the cable or the network."
        ),
    ))
}

/// The screen as the marks read it, the front app's id on its root.
async fn snapshot_on(wda: &mut Wda) -> Result<Snapshot, ProviderError> {
    let bundle = wda.active_app().await.map_err(call_error)?;
    let source = wda.source().await.map_err(call_error)?;
    let tree = words::tree_from_source(&source, bundle.as_deref());
    Snapshot::ios(&tree).map_err(super::marks::backend_error)
}

/// A gesture failed: a phone that locked meanwhile says so, and the next verb reads
/// the runner again from nothing.
async fn after_failed_act(phone: &Phone, wda: &mut Wda, error: CallError) -> ProviderError {
    if matches!(wda.locked().await, Ok(true)) {
        return locked_error(phone).await;
    }
    if matches!(error, CallError::Transport(_)) {
        wda.forget();
    }
    call_error(error)
}

/// What every act answers: sent, by this road, with no look after it
/// (검수 t-91811 P2-2), so an agent looks before it counts on the press.
fn acted() -> Value {
    json!({ "performed": true, ROAD_KEY: ROAD_WDA, MAC_POINTER_KEY: false,
            LANDED_KEY: LANDED_UNCONFIRMED })
}

/// Read the pressed screen until it stops changing (t-93254): a simulator's
/// settling ([`Settling`], its quiet window and ceiling), over the same read
/// `marks` makes. A read that differs from `before` — the tree the press was
/// proven on — or that no longer holds the pressed control (`stands`) has moved.
/// Reads are at least a poll apart; a phone's own read takes about 0.5 s
/// (2026-11-04), so the poll costs a phone nothing. A read that failed decides
/// nothing, and the press answers as sent whatever the reads came to.
///
/// The ceiling is the whole wait's (검수 t-93358 P3): a read still out when it
/// comes is let go, so a slow phone's press answers at the ceiling, not a read
/// later.
async fn settle_on(
    screen: &mut impl ScreenRead,
    before: &Snapshot,
    tapped: tokio::time::Instant,
    stands: impl Fn(&[ElementFace]) -> bool,
) -> Settled {
    use zerocode_core::agent_emulator::{EMULATOR_SETTLE_CEILING_MS, EMULATOR_SETTLE_QUIET_MS};
    let poll = Duration::from_millis(zerocode_core::computer_use::COMPUTER_SETTLE_POLL_MS);
    let ceiling = Duration::from_millis(EMULATOR_SETTLE_CEILING_MS);
    let mut settling = Settling::new(Duration::from_millis(EMULATOR_SETTLE_QUIET_MS), ceiling);
    let deadline = tapped + ceiling;
    let found = shape(&before.faces);
    let mut last = None;
    loop {
        let asked = tokio::time::Instant::now();
        let read = tokio::time::timeout_at(deadline, screen.read())
            .await
            .ok()
            .flatten();
        let seen = read.as_ref().map(|snapshot| shape(&snapshot.faces));
        if let Some(snapshot) = read {
            if seen.as_ref() != Some(&found) || !stands(&snapshot.faces) {
                settling.moved();
            }
            last = Some(snapshot);
        }
        let settle = settling.read(seen, tapped.elapsed());
        if settle != Settle::Reading {
            return Settled {
                settle,
                reads: settling.reads(),
                ms: u64::try_from(tapped.elapsed().as_millis()).unwrap_or(u64::MAX),
                last,
            };
        }
        let next = (asked + poll).min(deadline);
        tokio::time::sleep_until(next).await;
    }
}

/// One read of the screen a press settles on: the runner's, or a test's.
trait ScreenRead {
    fn read(&mut self) -> impl std::future::Future<Output = Option<Snapshot>> + Send;
}

impl ScreenRead for Wda {
    async fn read(&mut self) -> Option<Snapshot> {
        snapshot_on(self).await.ok()
    }
}

/// What a press by position answers once its screen settled: an act's answer
/// with how it settled, and its landing by that.
fn settled_act(settled: &Settled) -> Value {
    let mut answer = acted();
    answer[LANDED_KEY] = json!(settled.landed());
    answer[zerocode_core::agent_emulator::EMULATOR_SETTLE_KEY] = settled.said();
    answer
}

/// The guard a press on a real phone takes (검수 t-91811 P2-6): a payment and a
/// transfer are the person's whatever the desktop setting says, because the card
/// promises so and nobody may be near the phone; a delete follows the setting.
pub(super) fn phone_policy() -> crate::computer_use::confirm::Policy {
    crate::computer_use::confirm::policy().money_always_asks()
}

/// 검수 t-91811 P3-7, held back by the person on 2026-11-04 (t-93450 r5): a
/// screen that states a payment, a transfer or an amount is the person's
/// ([`words::money_refusal`]). There only a vertical scroll and a press that
/// backs out pass this; `text` and `home` never come here. Refused at once, with
/// nobody asked. `act` is at the screen's own points.
fn refuse_on_money_screen(snapshot: &Snapshot, act: words::MoneyAct) -> Result<(), ProviderError> {
    let (dx, dy) = (snapshot.screen.x, snapshot.screen.y);
    let on_tree = |(x, y): (f64, f64)| (x + dx, y + dy);
    let act = match act {
        words::MoneyAct::Press(x, y) => {
            let (x, y) = on_tree((x, y));
            words::MoneyAct::Press(x, y)
        }
        words::MoneyAct::Swipe { from, to } => words::MoneyAct::Swipe {
            from: on_tree(from),
            to: on_tree(to),
        },
        words::MoneyAct::Enter => words::MoneyAct::Enter,
    };
    refuse_money(&snapshot.raw, act)
}

/// The money guard's answer on a tree in the iPhone exporter's shape, with `act`
/// at the tree's own points — the real Android road's too (t-93824), so both
/// phones refuse with one code and one sentence.
pub(in crate::emulator) fn refuse_money(
    tree: &Value,
    act: words::MoneyAct,
) -> Result<(), ProviderError> {
    match words::money_refusal(tree, act) {
        Some(said) => Err(ProviderError::new(
            error_code::CONFIRMATION_REQUIRED,
            words::money_screen_sentence(&said),
        )),
        None => Ok(()),
    }
}

// ---- The verbs ----------------------------------------------------------------

pub(super) async fn marks_snapshot(handle: &str) -> Result<Snapshot, ProviderError> {
    let (_phone, mut wda) = driven(handle).await?;
    snapshot_on(&mut wda).await
}

/// A press by number: the screen is read again and must still hold the mark, its
/// app and its words; a payment, a transfer or a delete stops here by the person's
/// policy, with nobody asked. The tree is read for each press, because a person's
/// finger on the same phone is what no look can foresee.
pub(super) async fn click_mark(
    handle: &str,
    request: super::marks::PinnedTap,
) -> Result<Pressed, ProviderError> {
    let (phone, mut wda) = driven(handle).await?;
    let snapshot = snapshot_on(&mut wda).await?;
    let mut point = None;
    request.perform_on_tree(&snapshot.faces, snapshot.screen, phone_policy(), |x, y| {
        point = Some((x, y));
        Ok(())
    })?;
    let (x, y) = point.ok_or_else(|| super::marks::backend_error("no point was proven"))?;
    refuse_on_money_screen(
        &snapshot,
        words::MoneyAct::Press(x * snapshot.screen.width, y * snapshot.screen.height),
    )?;
    let (at_x, at_y) = (
        snapshot.screen.x + x * snapshot.screen.width,
        snapshot.screen.y + y * snapshot.screen.height,
    );
    if let Err(error) = wda.actions(&words::tap_actions(at_x, at_y)).await {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    let settled = settle_on(&mut *wda, &snapshot, tokio::time::Instant::now(), |faces| {
        request.stands_in(faces)
    })
    .await;
    Ok(Pressed {
        proof: Proof::Sent,
        settled: Some(settled),
    })
}

pub(crate) async fn tree(handle: &str) -> Result<Value, ProviderError> {
    let (_phone, mut wda) = driven(handle).await?;
    let bundle = wda.active_app().await.map_err(call_error)?;
    let source = wda.source().await.map_err(call_error)?;
    Ok(json!({
        "tree": words::tree_from_source(&source, bundle.as_deref()),
        "app": { "package": bundle },
    }))
}

/// A tap by position. A number is proven; a position is not, so the screen is read
/// and a guarded control under the point stops it as it stops a press by number.
pub(crate) async fn tap(handle: &str, x: f64, y: f64) -> Result<Value, ProviderError> {
    let (phone, mut wda) = driven(handle).await?;
    let snapshot = snapshot_on(&mut wda).await?;
    let (at_x, at_y) = (x * snapshot.screen.width, y * snapshot.screen.height);
    super::marks::refuse_guarded_at(&snapshot.faces, snapshot.screen, at_x, at_y, phone_policy())?;
    refuse_on_money_screen(&snapshot, words::MoneyAct::Press(at_x, at_y))?;
    if let Err(error) = wda
        .actions(&words::tap_actions(
            snapshot.screen.x + at_x,
            snapshot.screen.y + at_y,
        ))
        .await
    {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    let settled = settle_on(&mut *wda, &snapshot, tokio::time::Instant::now(), |_| true).await;
    Ok(settled_act(&settled))
}

pub(crate) async fn swipe(
    handle: &str,
    from: (f64, f64),
    to: (f64, f64),
    ms: Option<u32>,
) -> Result<Value, ProviderError> {
    const SWIPE_MS: u32 = 300;
    let (phone, mut wda) = driven(handle).await?;
    let before = snapshot_on(&mut wda).await?;
    let (sw, sh) = (before.screen.width, before.screen.height);
    refuse_on_money_screen(
        &before,
        words::MoneyAct::Swipe {
            from: (from.0 * sw, from.1 * sh),
            to: (to.0 * sw, to.1 * sh),
        },
    )?;
    let (width, height) = wda.window_size().await.map_err(call_error)?;
    let gesture = words::swipe_actions(
        (from.0 * width, from.1 * height),
        (to.0 * width, to.1 * height),
        ms.unwrap_or(SWIPE_MS),
    );
    if let Err(error) = wda.actions(&gesture).await {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    Ok(acted())
}

/// A scroll that stops (`scroll`): judged as a drag is on a screen that states
/// money, then dragged and rested before the finger lifts, so the list does not
/// coast past the rows after it.
pub(crate) async fn scroll(
    handle: &str,
    from: (f64, f64),
    to: (f64, f64),
) -> Result<Value, ProviderError> {
    let (phone, mut wda) = driven(handle).await?;
    let before = snapshot_on(&mut wda).await?;
    let (sw, sh) = (before.screen.width, before.screen.height);
    refuse_on_money_screen(
        &before,
        words::MoneyAct::Swipe {
            from: (from.0 * sw, from.1 * sh),
            to: (to.0 * sw, to.1 * sh),
        },
    )?;
    let (width, height) = wda.window_size().await.map_err(call_error)?;
    let gesture = words::scroll_actions(
        (from.0 * width, from.1 * height),
        (to.0 * width, to.1 * height),
    );
    if let Err(error) = wda.actions(&gesture).await {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    Ok(acted())
}

/// Typing: only into a field the phone says has the focus, and never a secret one.
/// A password is not an agent's to type, on a phone with nobody near it least of
/// all, so this refuses at once and the answer says so.
pub(crate) async fn text(handle: &str, text: &str) -> Result<Value, ProviderError> {
    // The simulator's own rule (검수 t-91811 P2-3): a line break would submit a
    // form past every guard, and a control character is no one's text.
    if !super::ios::sendable_text(text) {
        return Err(ProviderError::invalid_argument(super::ios::UNSENDABLE_TEXT));
    }
    let (phone, mut wda) = driven(handle).await?;
    match wda.focused_type().await.map_err(call_error)? {
        Some(kind) if words::is_secure_type(&kind) => {
            return Err(phone_error(
                PHONE_SECURE_FIELD,
                format!(
                    "{PHONE_SECURE_FIELD}: the focused field is a password field. Nothing was typed. A password, PIN or biometric is the person's; stop and tell them."
                ),
            ));
        }
        Some(_) => {}
        None => {
            return Err(ProviderError::invalid_argument(
                "no field has the focus on the phone; press the field first",
            ));
        }
    }
    if crate::computer_use::code_entry_ended() {
        return Err(crate::computer_use::ended_before_input());
    }
    if let Err(error) = wda.keys(text).await {
        if matches!(error, CallError::Ended) {
            return Err(crate::computer_use::ended_before_input());
        }
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    Ok(acted())
}

pub(crate) async fn button(handle: &str, name: &str) -> Result<Value, ProviderError> {
    let (phone, mut wda) = driven(handle).await?;
    let done = match name {
        "home" => wda.home().await,
        "enter" => {
            refuse_on_money_screen(&snapshot_on(&mut wda).await?, words::MoneyAct::Enter)?;
            wda.keys("\n").await
        }
        _ => {
            return Err(ProviderError::new(
                error_code::UNSUPPORTED_CAPABILITY,
                format!("a real phone takes `home` and `enter`, not `{name}`"),
            ));
        }
    };
    if let Err(error) = done {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    Ok(acted())
}

pub(crate) async fn foreground(handle: &str, app: &str) -> Result<Value, ProviderError> {
    let (_phone, mut wda) = driven(handle).await?;
    let bundle = wda.active_app().await.map_err(call_error)?;
    Ok(json!({
        super::checks::COUNT_KEY: usize::from(bundle.as_deref() == Some(app)),
        "app": { "package": bundle },
    }))
}

struct CachedApps {
    fetched_at: std::time::Instant,
    apps: Vec<(String, String)>,
}

struct AppListCache {
    ttl: Duration,
    entries: HashMap<String, CachedApps>,
}

impl AppListCache {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: HashMap::new(),
        }
    }

    fn get(&self, handle: &str, now: std::time::Instant) -> Option<&[(String, String)]> {
        let entry = self.entries.get(handle)?;
        (now.saturating_duration_since(entry.fetched_at) < self.ttl)
            .then_some(entry.apps.as_slice())
    }

    fn insert(&mut self, handle: &str, apps: Vec<(String, String)>, now: std::time::Instant) {
        self.entries.insert(
            handle.to_string(),
            CachedApps {
                fetched_at: now,
                apps,
            },
        );
    }
}

static APP_CACHE: Mutex<Option<AppListCache>> = Mutex::new(None);

fn cached_apps_get(handle: &str) -> Option<Vec<(String, String)>> {
    let guard = APP_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .as_ref()
        .and_then(|cache| cache.get(handle, std::time::Instant::now()))
        .map(|apps| apps.to_vec())
}

fn cached_apps_put(handle: &str, apps: Vec<(String, String)>) {
    let mut guard = APP_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .get_or_insert_with(|| AppListCache::new(APP_CACHE_TTL))
        .insert(handle, apps, std::time::Instant::now());
}

#[cfg(target_os = "macos")]
fn parse_apps_in_devicectl_json(raw: &str) -> Vec<(String, String)> {
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(entries) = parsed.pointer("/result/apps").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for entry in entries {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let bundle_id = entry
            .get("bundleIdentifier")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() || bundle_id.is_empty() {
            continue;
        }
        if seen.insert(bundle_id.to_string()) {
            apps.push((name.to_string(), bundle_id.to_string()));
        }
    }
    apps
}

fn filter_and_sort_apps(apps: &[(String, String)], query: Option<&str>) -> Vec<(String, String)> {
    let needle = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);

    let mut ranked: Vec<(u8, String, String, (String, String))> = apps
        .iter()
        .filter_map(|(name, bundle_id)| {
            let name_lower = name.to_lowercase();
            let bundle_lower = bundle_id.to_lowercase();
            let rank = match needle.as_deref() {
                None => 0_u8,
                Some(q) if name_lower == q || bundle_lower == q => 0_u8,
                Some(q) if name_lower.starts_with(q) || bundle_lower.starts_with(q) => 1_u8,
                Some(q) if name_lower.contains(q) || bundle_lower.contains(q) => 2_u8,
                Some(_) => return None,
            };
            Some((
                rank,
                name_lower,
                bundle_lower,
                (name.clone(), bundle_id.clone()),
            ))
        })
        .collect();

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    ranked.truncate(APPS_MAX);
    ranked.into_iter().map(|(_, _, _, pair)| pair).collect()
}

/// Pure parser/matcher for `devicectl device info apps --json-output`, keeping
/// exact matches before prefix and substring matches and capping at 40 rows.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn match_app_in_devicectl_json(raw: &str, query: Option<&str>) -> Vec<(String, String)> {
    let apps = parse_apps_in_devicectl_json(raw);
    filter_and_sort_apps(&apps, query)
}

fn looks_like_bundle_id(value: &str) -> bool {
    value.contains('.')
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn read_apps_from_devicectl(udid: &str) -> Result<Vec<(String, String)>, String> {
    #[cfg(target_os = "macos")]
    {
        let directory = super::scratch_directory();
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let file = directory.join(format!("devicectl-apps-{}.json", uuid::Uuid::new_v4()));
        let mut command = super::ios::devicectl_command();
        command
            .args([
                "device",
                "info",
                "apps",
                "--device",
                udid,
                "--include-all-apps",
                "--quiet",
                "--timeout",
            ])
            .arg(APPS_READ_SECS.to_string())
            .arg("--json-output")
            .arg(&file);
        let ran = super::process::run_bounded(
            command,
            Duration::from_secs(APPS_READ_SECS + 1),
            8 * 1024 * 1024,
        )
        .and_then(|out| out.ensure_success("devicectl"));
        let text = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        ran.map_err(|_| "Xcode's devicectl could not list installed apps".to_string())?;
        let raw = text.map_err(|error| error.to_string())?;
        Ok(parse_apps_in_devicectl_json(&raw))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (udid, APPS_READ_SECS);
        Err("a real iPhone can be driven from a Mac only".to_string())
    }
}

async fn apps_for_phone(
    handle: &str,
    phone: &Phone,
) -> Result<Vec<(String, String)>, ProviderError> {
    if let Some(cached) = cached_apps_get(handle) {
        return Ok(cached);
    }
    let udid = if let Some(udid) = phone.road.udid() {
        udid.to_string()
    } else {
        let handle_owned = handle.to_string();
        within(DEVICECTL_WAIT, not_found_yet, move || {
            read_phone(&handle_owned).map(|facts| facts.udid)
        })
        .await?
        .map_err(ProviderError::invalid_argument)?
    };
    let fetched = within(
        APPS_WAIT,
        |wait| {
            phone_error(
                PHONE_UNREACHABLE,
                format!(
                    "{PHONE_UNREACHABLE}: devicectl did not return installed apps within {} s",
                    wait.as_secs()
                ),
            )
        },
        move || read_apps_from_devicectl(&udid),
    )
    .await?
    .map_err(|why| phone_error(PHONE_UNREACHABLE, why))?;
    cached_apps_put(handle, fetched.clone());
    Ok(fetched)
}

pub(crate) async fn list_apps(handle: &str, query: Option<&str>) -> Result<Value, ProviderError> {
    let found = handle.to_string();
    let phone = within(DEVICECTL_WAIT, not_found_yet, move || phone(&found)).await??;
    let road = Arc::clone(&phone.road);
    let allowed = on_a_worker(move || road.allowed()).await?;
    if !allowed {
        return Err(phone_error(
            PHONE_NOT_ALLOWED,
            words::not_allowed_sentence(handle),
        ));
    }
    let all_apps = apps_for_phone(handle, &phone).await?;
    let rows: Vec<Value> = filter_and_sort_apps(&all_apps, query)
        .into_iter()
        .map(|(name, bundle_id)| json!({ "name": name, "bundleId": bundle_id }))
        .collect();
    Ok(json!({ "apps": rows }))
}

pub(crate) async fn launch_app(handle: &str, app: &str) -> Result<Value, ProviderError> {
    let asked = app.trim();
    if asked.is_empty() {
        return Err(ProviderError::invalid_argument(
            "app name or bundleId is required",
        ));
    }
    let (phone, mut wda) = driven(handle).await?;
    let (bundle_id, resolved_name) = if looks_like_bundle_id(asked) {
        (asked.to_string(), asked.to_string())
    } else {
        let all_apps = apps_for_phone(handle, &phone).await?;
        let matched = filter_and_sort_apps(&all_apps, Some(asked));
        match matched.into_iter().next() {
            Some((name, bundle_id)) => (bundle_id, name),
            None => {
                return Err(ProviderError::invalid_argument(format!(
                    "App '{asked}' not found on this iPhone."
                )));
            }
        }
    };
    if let Err(error) = wda.activate_app(&bundle_id).await {
        return Err(after_failed_act(&phone, &mut wda, error).await);
    }
    tokio::time::sleep(LAUNCH_SETTLE_WAIT).await;
    Ok(json!({
        "launched": true,
        "bundleId": bundle_id,
        "name": resolved_name,
    }))
}

/// The phone's screen as PNG bytes. A refusal keeps its code, `phone_locked` for a
/// locked phone as a press says it (t-93450 항목 7).
pub(crate) async fn shot(handle: &str) -> Result<Vec<u8>, ProviderError> {
    let (_phone, wda) = driven(handle).await?;
    wda.screenshot().await.map_err(call_error)
}

/// [`shot`] for a reader that keeps only the sentence.
pub(crate) async fn screenshot(handle: &str) -> Result<Vec<u8>, String> {
    shot(handle).await.map_err(|error| error.message)
}

// ---- Setup: only after the person's answer -------------------------------------

/// Where a phone's build stands, for `list`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Setup {
    Building,
    Failed(String),
}

static SETUPS: Mutex<Option<HashMap<String, Setup>>> = Mutex::new(None);

fn set_setup(handle: &str, setup: Option<Setup>) {
    let mut held = SETUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = held.get_or_insert_with(HashMap::new);
    match setup {
        Some(setup) => {
            map.insert(handle.to_string(), setup);
        }
        None => {
            map.remove(handle);
        }
    }
}

/// Mark this phone as building, unless it already is (검수 t-91811 P2-4): a second
/// `phone-install` during a build of minutes starts no second build in the same
/// folder.
fn claim_build(handle: &str) -> bool {
    let mut held = SETUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = held.get_or_insert_with(HashMap::new);
    if map.get(handle) == Some(&Setup::Building) {
        return false;
    }
    map.insert(handle.to_string(), Setup::Building);
    true
}

fn installing() -> Value {
    json!({ "installing": true, "watch": "run list: this phone's row says setup while it builds, and drivable when it stands" })
}

fn setup_of(handle: &str) -> Option<Setup> {
    SETUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|map| map.get(handle).cloned())
}

/// `list`'s rows, told what stands: an iOS row is drivable once the person allowed
/// the road and a build stands for this phone's id. Passive listing uses only an
/// already-cached seal key and never triggers an interactive Keychain read.
#[cfg(target_os = "macos")]
pub(super) fn overlay(rows: &mut [zerocode_core::agent_emulator::physical::PhysicalDevice]) {
    let document = document();
    overlay_with(rows, document.as_ref(), seal(), |handle| {
        phone_dir(handle).is_some_and(|dir| supply::xctestrun_in(&dir).is_some())
    });
}

#[cfg(any(target_os = "macos", all(test, unix)))]
pub(super) fn overlay_with(
    rows: &mut [zerocode_core::agent_emulator::physical::PhysicalDevice],
    document: Option<&SettingsDocument>,
    seal: &Seal,
    has_build: impl Fn(&str) -> bool,
) {
    use zerocode_core::agent_emulator::physical::{LinkState, REAL_PHONE_REASON};
    for row in rows {
        let Some(handle) = row.device.clone() else {
            continue;
        };
        #[cfg(target_os = "macos")]
        match setup_of(&handle) {
            Some(Setup::Building) => row.setup = Some("building".to_string()),
            Some(Setup::Failed(why)) => row.setup = Some(why),
            None => {}
        }
        let built = has_build(&handle);
        let allowed = built
            && row.state == LinkState::Connected
            && document.is_some_and(|document| seal.allows(document, &handle));
        if allowed {
            row.drivable = true;
            row.reason = REAL_PHONE_REASON;
        }
    }
}

/// What a build's steps run under (검수 t-91811 P3-3): the background band, so a
/// build of minutes leaves a low-spec Mac's foreground to the person.
const LOW_PRIORITY: [&str; 2] = ["/usr/sbin/taskpolicy", "-b"];

/// The steps of a build: the fetch and `xcodebuild`.
const BUILD_STEPS: [&str; 2] = ["git", "xcodebuild"];

/// One step of a build: at a low priority, under the watched shell, so it ends
/// with its pipe — the window's end however it came, or [`stop_builds`].
fn build_command(program: &str, args: &[String]) -> std::process::Command {
    let mut line = vec![LOW_PRIORITY[1].to_string()];
    if program == "xcodebuild" {
        line.push("/usr/bin/xcrun".to_string());
    }
    line.push(program.to_string());
    line.extend(args.iter().cloned());
    runner::watched(LOW_PRIORITY[0], &line)
}

/// The pipes of the builds running now; dropping one ends its build.
static BUILDS: Mutex<Vec<(u64, crate::proc::SealedStdin)>> = Mutex::new(Vec::new());

fn builds() -> std::sync::MutexGuard<'static, Vec<(u64, crate::proc::SealedStdin)>> {
    BUILDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Run a step made by [`build_command`], its pipe held where [`stop_builds`]
/// drops it, and let go of when it ends or runs past `cap` (검수 t-93698 P2-1:
/// dropping it there is what ends a build that hangs).
fn run_build(
    command: std::process::Command,
    cap: Duration,
) -> Result<super::process::BoundedOutput, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let let_go = || builds().retain(|(held, _)| *held != id);
    let out = super::process::run_bounded_leashed(command, cap, TOOL_OUTPUT_BYTES, &mut |leash| {
        match leash {
            Some(leash) => builds().push((id, leash)),
            None => let_go(),
        }
    });
    let_go();
    out
}

/// Every build ends: with the window, and when the person turns the road off.
fn stop_builds() {
    builds().clear();
}

struct MachineTools;

impl supply::Tools for MachineTools {
    fn run(&mut self, program: &str, args: &[String], cwd: &Path) -> Result<String, String> {
        let step = BUILD_STEPS.contains(&program);
        let mut command = if step {
            build_command(program, args)
        } else {
            let mut command = crate::proc::quiet_command(program);
            command.args(args);
            command
        };
        command.current_dir(cwd);
        if program == "git" {
            command
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0");
        }
        let cap = if program == "xcodebuild" {
            BUILD_CAP
        } else {
            GIT_CAP
        };
        let out = if step {
            run_build(command, cap)?
        } else {
            super::process::run_bounded(command, cap, TOOL_OUTPUT_BYTES)?
        };
        if out.status.success() {
            Ok(out.stdout_text())
        } else if program == "xcodebuild" {
            // Its log names the team, paths and ids; it stays on the Mac.
            let log = cwd.with_file_name("build.log");
            let _ = std::fs::write(&log, out.diagnostic());
            Err(format!(
                "the build failed; its log is {}. Tell the person: signing may need them in Xcode.",
                log.display()
            ))
        } else {
            Err(format!("{program} failed"))
        }
    }
}

fn read_teams() -> Vec<Team> {
    let Some(root) = data_root() else {
        return Vec::new();
    };
    let _ = std::fs::create_dir_all(&root);
    let file = root.join("xcode-prefs.plist");
    let exported = crate::proc::quiet_command("/usr/bin/defaults")
        .args(["export", "com.apple.dt.Xcode"])
        .arg(&file)
        .status()
        .is_ok_and(|status| status.success());
    let teams = exported
        .then(|| {
            crate::proc::quiet_command("/usr/bin/plutil")
                .args([
                    "-extract",
                    "IDEProvisioningTeamByIdentifier",
                    "json",
                    "-o",
                    "-",
                ])
                .arg(&file)
                .output()
                .ok()
        })
        .flatten()
        .map(|out| words::parse_teams(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    teams
}

/// Write the person's answer for this phone, by the only road: their press on the
/// card.
fn commit_allowed(team: &Team, handle: &str) -> Result<(), String> {
    let app = super::WINDOW.get().ok_or("no window")?;
    crate::settings_runtime::mutate_settings(
        app.state::<crate::AppState>().settings(),
        |document| seal().allow(document, &team.id, handle),
    )
    .map(|snapshot| announce(app, &snapshot))
}

/// Write the person's answer for one Android phone, by the only road: their
/// press on the card.
pub(super) fn commit_android(handle: &str) -> Result<(), String> {
    let app = super::WINDOW.get().ok_or("no window")?;
    crate::settings_runtime::mutate_settings(
        app.state::<crate::AppState>().settings(),
        |document| seal().allow_android(document, handle),
    )
    .map(|snapshot| announce(app, &snapshot))
}

/// Take back the person's answer for one Android phone; the others stand.
pub(super) fn withdraw_one(handle: &str) -> Result<(), String> {
    let app = super::WINDOW.get().ok_or("no window")?;
    crate::settings_runtime::mutate_settings(
        app.state::<crate::AppState>().settings(),
        |document| {
            document.emulator_real_phone_consent.remove(handle);
            Ok(())
        },
    )
    .map(|snapshot| announce(app, &snapshot))
}

/// The page paints the switches from the settings it holds: tell it they moved.
fn announce(app: &tauri::AppHandle, snapshot: &crate::settings_runtime::SettingsSnapshot) {
    use crate::settings_runtime::setting_key;
    crate::settings_runtime::emit_settings_changed(
        app,
        "",
        snapshot.revision,
        &[
            setting_key::EMULATOR_REAL_PHONE_CONSENT,
            setting_key::EMULATOR_REAL_PHONE_TEAM,
            setting_key::EMULATOR_REAL_PHONE_UNATTENDED,
        ],
    );
}

/// Take the person's answers back. A person's own road, so nothing stands after it.
pub(crate) fn withdraw(document: &mut SettingsDocument) {
    document.emulator_real_phone_consent.clear();
    document.emulator_real_phone_team = String::new();
    document.emulator_real_phone_unattended = String::new();
}

/// The road's consent is off: runners end now, however many there are.
pub(crate) fn turned_off() {
    stop_all();
}

/// `phone-install`: one card the first time, then a build and an install in the
/// background; `list` says how it goes. With the person's answer standing for this
/// team there is no card, and with a build standing for it there is no build.
pub(crate) async fn install(handle: &str, team: Option<&str>) -> Result<Value, ProviderError> {
    if setup_of(handle) == Some(Setup::Building) {
        return Ok(installing());
    }
    let asked = team.map(str::to_string);
    let handle_owned = handle.to_string();
    let chosen = on_a_worker(move || -> Result<(PhoneFacts, Team), ProviderError> {
        let facts = read_phone(&handle_owned).map_err(ProviderError::invalid_argument)?;
        let teams = read_teams();
        let team = words::choose_team(&teams, asked.as_deref())
            .map_err(|why| phone_error(words::PHONE_TEAM_REQUIRED, why))?
            .clone();
        Ok((facts, team))
    })
    .await??;
    let (facts, team) = chosen;
    let card = document().is_none_or(|document| seal().card_needed(&document, &team.id, handle));
    if card {
        let sentence = words::consent_sentence(&team, &facts.name);
        let args = json!({
            "phone": facts.name, "team": team.name, "kind": team.kind, "tag": words::WDA_TAG,
        });
        let decision = on_a_worker(move || {
            crate::computer_use::confirm::handoff_said(
                &sentence,
                words::CONSENT_KEY,
                args,
                CARD_WAIT_MS,
            )
        })
        .await?;
        refuse_unless_allowed(decision)?;
        commit_allowed(&team, handle).map_err(super::marks::backend_error)?;
    }
    let dir = phone_dir(handle).ok_or_else(|| super::marks::backend_error("no window"))?;
    std::fs::create_dir_all(&dir).map_err(super::marks::backend_error)?;
    let stamp = words::BuildStamp::new(supply::TAP_NO_WAIT_PATCH, &team.id, &facts.os);
    if supply::built_for(&dir, &stamp).is_some() {
        set_setup(handle, None);
        return Ok(json!({ "installed": true, "built": false }));
    }
    if !claim_build(handle) {
        return Ok(installing());
    }
    let building = handle.to_string();
    let udid = facts.udid;
    let os = facts.os;
    super::mark_real_phone_input();
    std::thread::Builder::new()
        .name("phone-build".to_string())
        .spawn(move || {
            let built = supply::prepare(&mut MachineTools, &dir, &team, &udid, &os);
            set_setup(&building, built.err().map(Setup::Failed));
        })
        .map_err(|error| {
            set_setup(handle, None);
            super::marks::backend_error(error)
        })?;
    Ok(installing())
}

pub(super) fn refuse_unless_allowed(
    decision: crate::computer_use::confirm::Decision,
) -> Result<(), ProviderError> {
    use crate::computer_use::confirm::Decision;
    match decision {
        Decision::Allowed => Ok(()),
        Decision::Refused => Err(ProviderError::new(
            error_code::CONFIRMATION_REFUSED,
            "the person said no; nothing changed. Do not ask again.",
        )),
        Decision::TimedOut => Err(ProviderError::new(
            error_code::CONFIRMATION_TIMEOUT,
            "nobody answered the card; nothing changed. Use another road or tell the person.",
        )),
    }
}

/// `phone-remove`: after the person's answer, the runner off the phone, the build
/// off the Mac, and the road off.
pub(crate) async fn remove(handle: &str) -> Result<Value, ProviderError> {
    let handle_owned = handle.to_string();
    let facts = on_a_worker(move || read_phone(&handle_owned))
        .await?
        .map_err(ProviderError::invalid_argument)?;
    let sentence = words::remove_sentence(&facts.name);
    let args = json!({ "phone": facts.name });
    let decision = on_a_worker(move || {
        crate::computer_use::confirm::handoff_said(&sentence, words::REMOVE_KEY, args, CARD_WAIT_MS)
    })
    .await?;
    refuse_unless_allowed(decision)?;
    // The answer goes first (검수 t-93698 P3): a verb that comes between the stop
    // and the withdrawal would find it standing and start a runner again.
    let withdrawn = withdraw_now();
    let handle_owned = handle.to_string();
    super::mark_real_phone_input();
    let phone_note = on_a_worker(move || {
        // Consent is withdrawn for every phone, so every runner ends (검수 t-91811 P3-1).
        turned_off();
        take_off(&handle_owned, Some(&facts.udid))
    })
    .await?;
    withdrawn?;
    Ok(json!({ "removed": true, "phone": phone_note }))
}

/// The person's own 「지우기」 in Settings: every phone's runner ends, each phone
/// this Mac built for and can reach loses its copy, every build goes, and the road
/// is off. Blocks.
pub(crate) fn remove_all() -> Result<Value, String> {
    turned_off();
    let connected = read_phones().unwrap_or_default();
    let mut removed = Vec::new();
    let built = data_root()
        .and_then(|root| std::fs::read_dir(root).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| words::is_real_phone(name));
    for handle in built {
        let udid = connected
            .iter()
            .find(|phone| phone.handle == handle)
            .map(|phone| phone.udid.as_str());
        removed.push(json!({ "device": handle, "phone": take_off(&handle, udid) }));
    }
    removed.extend(super::android::phone::take_off_all());
    withdraw_now().map_err(|error| error.message)?;
    Ok(json!({ "removed": removed }))
}

fn withdraw_now() -> Result<(), ProviderError> {
    let app = super::WINDOW
        .get()
        .ok_or_else(|| super::marks::backend_error("no window"))?;
    crate::settings_runtime::mutate_settings(
        app.state::<crate::AppState>().settings(),
        |document| {
            withdraw(document);
            Ok(())
        },
    )
    .map(|snapshot| announce(app, &snapshot))
    .map_err(super::marks::backend_error)
}

/// One phone's runner and build gone: the copy on the phone by the team its build
/// was signed with, read off the build itself (검수 t-91811 P2-1), so a road the
/// person already turned off still takes its app away. Then the build on the Mac.
/// Blocks; says what became of the phone's copy.
fn take_off(handle: &str, udid: Option<&str>) -> &'static str {
    let known = phones()
        .as_ref()
        .and_then(|known| known.get(handle))
        .cloned();
    if let Some(phone) = known {
        phone.life.stop_and_wait();
    }
    let team = phone_dir(handle).and_then(|dir| supply::built_team(&dir));
    let note = match (team, udid) {
        (None, _) => "nothing was built for this phone, so nothing of ours is on it",
        (Some(_), None) => {
            "the phone is not connected; its copy stays until the person deletes the app or connects it and removes again"
        }
        (Some(team), Some(udid)) => uninstall_runner(udid, &team),
    };
    if let Some(dir) = phone_dir(handle) {
        let _ = std::fs::remove_dir_all(dir);
    }
    set_setup(handle, None);
    note
}

fn uninstall_runner(udid: &str, team: &str) -> &'static str {
    #[cfg(target_os = "macos")]
    {
        let mut command = super::ios::devicectl_command();
        command
            .args(["device", "uninstall", "app", "--device"])
            .arg(udid)
            .arg(format!("{}.xctrunner", words::runner_bundle_id(team)));
        match super::process::run_bounded(command, GIT_CAP, TOOL_OUTPUT_BYTES)
            .and_then(|out| out.ensure_success("devicectl"))
        {
            Ok(_) => "removed from the phone",
            Err(_) => "the phone did not answer; its copy stays until the person deletes the app",
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (udid, team);
        "a real iPhone can be driven from a Mac only"
    }
}

// ---- Readiness -----------------------------------------------------------------

/// `phone-check`: everything unattended use needs, read once. It starts the runner
/// when it may, because a runner that comes up is the only proof one will.
pub(crate) async fn check(handle: &str) -> Result<Value, ProviderError> {
    let handle_owned = handle.to_string();
    let mut items = on_a_worker(move || machine_items(&handle_owned)).await??;
    let can_start = items
        .iter()
        .filter(|item| matches!(item.name, "consent" | "build" | "connected"))
        .all(|item| item.ok == Some(true));
    if can_start {
        match driven(handle).await {
            Ok((phone, _wda)) => {
                items.push(CheckItem::new(
                    "runner",
                    Some(true),
                    phone.life.phase().word(),
                ));
                items.push(CheckItem::new("phoneLocked", Some(true), "not locked"));
            }
            Err(error) if error.code == PHONE_LOCKED => {
                items.push(CheckItem::new("runner", None, "a locked phone cannot say"));
                items.push(CheckItem::new(
                    "phoneLocked",
                    Some(false),
                    "locked: every press is refused until the person unlocks it",
                ));
            }
            Err(error) => {
                items.push(CheckItem::new("runner", Some(false), error.message));
                items.push(CheckItem::new(
                    "phoneLocked",
                    None,
                    "unreadable without a runner",
                ));
            }
        }
    } else {
        items.push(CheckItem::new(
            "runner",
            Some(false),
            "not started: consent, build and connection come first",
        ));
        items.push(CheckItem::new(
            "phoneLocked",
            None,
            "unreadable without a runner",
        ));
    }
    Ok(words::check_answer(items))
}

fn output_of(program: &str, args: &[&str]) -> Option<String> {
    crate::proc::quiet_command(program)
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn machine_items(handle: &str) -> Result<Vec<CheckItem>, ProviderError> {
    let facts = read_phone(handle).map_err(ProviderError::invalid_argument)?;
    let mut items = Vec::new();
    let reached = facts
        .tunnel
        .as_deref()
        .is_some_and(|word| word != "unavailable");
    items.push(CheckItem::new(
        "connected",
        Some(reached),
        if reached {
            "the Mac reaches the phone"
        } else {
            "the Mac cannot reach the phone now"
        },
    ));
    let developer = facts.developer_mode.as_deref() == Some("enabled");
    items.push(CheckItem::new(
        "developerMode",
        facts.developer_mode.as_ref().map(|_| developer),
        facts
            .developer_mode
            .clone()
            .unwrap_or_else(|| "the phone did not say".to_string()),
    ));
    let team = allowed_team(handle);
    items.push(CheckItem::new(
        "consent",
        Some(team.is_some()),
        if team.is_some() {
            "the person allowed this phone, until they turn it off"
        } else {
            "not allowed: phone-install puts a card to the person"
        },
    ));
    let dir = phone_dir(handle);
    let built = dir
        .as_deref()
        .is_some_and(|dir| supply::xctestrun_in(dir).is_some());
    items.push(CheckItem::new(
        "build",
        Some(built),
        if built { "stands" } else { "none" },
    ));
    let today = crate::now_epoch_ms() / 86_400_000;
    let ends = dir
        .as_deref()
        .filter(|_| built)
        .and_then(|dir| supply::signature_ends(dir, &mut MachineTools));
    let days_left = ends
        .as_deref()
        .and_then(words::iso_days)
        .map(|days| days - today);
    items.push(CheckItem::new(
        "signature",
        days_left.map(|left| left >= SIGNATURE_DAYS_FLOOR),
        days_left.map_or_else(
            || "unread: no build, or its profile could not be read".to_string(),
            |left| format!("{left} days left"),
        ),
    ));
    let unattended = team.is_some() && unattended_now();
    items.push(CheckItem::new(
        "unattended",
        Some(unattended),
        if unattended {
            "on: the runner stays up and comes back on its own"
        } else {
            "off: the runner ends after 5 minutes unused; the person turns this on in Settings"
        },
    ));
    let roads = locked_roads_now();
    items.push(CheckItem::new(
        "mirroring",
        Some(roads.mirroring_installed),
        if !roads.mirroring_installed {
            "not on this Mac"
        } else if roads.mirroring_running {
            "the app is running; it works only on a locked phone"
        } else {
            "installed and not running; the person opens it"
        },
    ));
    items.push(CheckItem::new(
        "inputSetting",
        Some(roads.shared_desktop),
        if roads.shared_desktop {
            "shared desktop: mirroring may borrow the Mac's pointer"
        } else {
            "background only: this road does not need more; mirroring cannot press by pointer"
        },
    ));
    let pmset = output_of("/usr/bin/pmset", &["-g"]).unwrap_or_default();
    let sleep = words::sleep_minutes(&pmset, "sleep");
    items.push(CheckItem::new(
        "macSleep",
        sleep.map(|minutes| minutes == 0),
        sleep.map_or_else(
            || "unread".to_string(),
            |minutes| {
                if minutes == 0 {
                    "the Mac does not sleep on its own".to_string()
                } else {
                    format!(
                        "the Mac sleeps after {minutes} minutes idle, and the phone goes with it"
                    )
                }
            },
        ),
    ));
    let display = words::sleep_minutes(&pmset, "displaysleep");
    items.push(CheckItem::new(
        "macDisplay",
        display.map(|_| true),
        display.map_or_else(
            || "unread".to_string(),
            |minutes| format!("the display sleeps after {minutes} minutes (0 is never); this road does not need it"),
        ),
    ));
    let locked = output_of(
        "/bin/sh",
        &[
            "-c",
            "ioreg -n Root -d1 -a | plutil -extract IOConsoleLocked raw -o - -",
        ],
    );
    let locked = locked.as_deref().map(str::trim);
    items.push(CheckItem::new(
        "macScreenLock",
        locked.map(|word| word == "false"),
        match locked {
            Some("false") => "not locked",
            Some(_) => "locked: this road still works; mirroring and other desktop roads do not",
            None => "unread",
        },
    ));
    items.push(CheckItem::new(
        "phoneAutoLock",
        None,
        "this window cannot read the phone's Auto-Lock setting; a phone that locks itself stops this road until the person unlocks it",
    ));
    Ok(items)
}

#[cfg(all(test, target_os = "macos"))]
mod bench;
/// The road's tests stand a runner up the way the window does, under the
/// `/bin/sh` watcher ([`runner::watched`]) with a shell line for `xcodebuild`: a
/// Mac's road, which no Windows build has a shell for (ZO m-94033: there every
/// start failed as `phone_not_installed`).
#[cfg(all(test, unix))]
mod tests;
