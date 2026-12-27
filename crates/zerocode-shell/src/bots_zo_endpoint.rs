//! One turn of an endpoint bot: an isolated `zo` that talks to the bot's own
//! endpoint and to nothing else.
//!
//! The launch is `build_isolated_zo_launch` with this crate's quiet-command
//! factory, and nothing is added to the `Command` it returns that touches its
//! environment: the child gets the prepared replacement environment and no
//! sign-in of the person's (design D6). The executable is the one the app
//! bundle carries; a build without it fails closed rather than looking for a
//! `zo` on the `PATH` or in the person's home.
//!
//! While the turn writes, its words so far can be handed on (`on_live`): the
//! text of each `assistant_delta` line `zo` has printed to its standard output,
//! with the bot's key masked — nothing from its standard error, nothing it
//! thought, and never a piece of the key, not even its beginning.
//!
//! Each turn gets a private home of its own under one parent folder
//! (`zerocode-bot-zo` in the system temp folder). The home goes after the
//! turn's process group has been waited for, however the turn ended, and a
//! start-up sweep removes what a killed window left behind (design D8).

use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use url::Url;
use uuid::Uuid;
use zerocode_core::bots::zo_isolation::{
    BotZoEndpoint, PreparedBotZo, build_isolated_zo_launch, prepare_isolated_bot_zo_env,
};
use zerocode_core::bots::{BotCustomEndpoint, ZO_BOT_TURN_TIMEOUT_SECS};

/// The folder under the system temp folder that holds every turn's home.
const BOT_ZO_PARENT_DIR: &str = "zerocode-bot-zo";
/// What a turn's home is called under that folder, then a fresh UUID.
const TURN_HOME_PREFIX: &str = "turn-";
/// The one provider name the isolated settings give the bot's endpoint.
const PROVIDER_NAME: &str = "BotEndpoint";
/// How long a stopped turn has to leave on `SIGTERM` before `SIGKILL`.
const TERM_GRACE: Duration = Duration::from_secs(3);
/// How long to wait for a killed turn to be reaped before giving up on it.
const REAP_LIMIT: Duration = Duration::from_secs(5);
/// How long a finished turn's pipes get to reach their end.
const PIPE_GRACE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
/// How often the words so far are handed on while a turn is writing: the page
/// takes one update every 33 ms, so more would be dropped there.
const LIVE_GAP: Duration = Duration::from_millis(33);
/// The most of one turn's words that are handed on; the whole answer still
/// comes at the end, whatever this is.
const LIVE_LIMIT: usize = 1024 * 1024;
/// The longest line of `zo`'s output looked at for words; a longer one is not words.
const LIVE_LINE_LIMIT: usize = 4 * 1024 * 1024;
/// What of a turn's output is kept; the rest is read and dropped.
const STDOUT_LIMIT: usize = 16 * 1024 * 1024;
const STDERR_TAIL: usize = 8 * 1024;
/// How reqwest words a request that never completed — a closed port, a name
/// that does not resolve, a handshake that failed. `zo` prints it behind
/// `http error:`; an answer with an error status reads `api returned` instead.
/// The closed-port case of the real-`zo` proof pins this text.
const UNREACHABLE_MARK: &str = "error sending request for url";
/// How much of `zo`'s own words a failed turn hands back to the person.
const DETAIL_CHARS: usize = 400;

/// Why an endpoint bot's turn did not give an answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EndpointRunError {
    /// This build carries no `zo`; nothing else is tried.
    BundledZoMissing,
    /// The endpoint, the home or the launch could not be made ready.
    Prepare(String),
    /// The bundled `zo` could not be started.
    Spawn(String),
    /// The endpoint did not take the request at all.
    EndpointUnreachable { host: String },
    /// The endpoint took the turn's whole time and gave no answer.
    EndpointTimedOut { host: String, timeout_secs: u64 },
    /// `zo` ran and the turn failed; the words are `zo`'s, key removed.
    TurnFailed(String),
    /// `zo` finished and said nothing.
    NoAnswer,
    /// The person stopped the turn: its processes are gone, and nothing it
    /// had said so far is kept.
    Cancelled,
}

impl EndpointRunError {
    /// The fixed words the room and the window turn into the person's
    /// language, for the two failures that name the endpoint. Every one is
    /// safe to keep: a host the person typed and a number of seconds.
    pub(crate) fn token(&self) -> Option<String> {
        match self {
            Self::EndpointUnreachable { host } => Some(format!("endpoint_unreachable {host}")),
            Self::EndpointTimedOut { host, timeout_secs } => {
                Some(format!("endpoint_timed_out {timeout_secs} {host}"))
            }
            _ => None,
        }
    }

    /// What the person who pressed the turn is told.
    pub(crate) fn words(&self) -> String {
        if let Some(token) = self.token() {
            return token;
        }
        match self {
            Self::BundledZoMissing => "this build carries no bundled zo".to_string(),
            Self::Prepare(why) => format!("the endpoint turn could not be prepared: {why}"),
            Self::Spawn(why) => format!("the bundled zo could not be started: {why}"),
            Self::TurnFailed(why) => why.clone(),
            Self::NoAnswer => "the endpoint gave no answer".to_string(),
            Self::Cancelled => "the turn was stopped".to_string(),
            Self::EndpointUnreachable { .. } | Self::EndpointTimedOut { .. } => {
                unreachable!("they have a token")
            }
        }
    }
}

/// One turn to run.
pub(crate) struct EndpointTurn<'a> {
    /// The absolute path of the bundled `zo`.
    pub(crate) zo_binary: &'a Path,
    /// The folder the turn's private home is made under.
    pub(crate) parent: &'a Path,
    pub(crate) endpoint: &'a BotCustomEndpoint,
    pub(crate) api_key: Option<&'a str>,
    /// Sent on `zo`'s standard input, never in an argument.
    pub(crate) prompt: &'a str,
    /// The turn's whole time, from the start of the process.
    pub(crate) timeout: Duration,
    /// Set by the person's Stop: the turn's process group is ended and the
    /// turn gives [`EndpointRunError::Cancelled`].
    pub(crate) cancel: Option<&'a AtomicBool>,
}

/// The `zo` this build carries, or [`EndpointRunError::BundledZoMissing`].
pub(crate) fn bundled_zo(resource_dir: Option<&Path>) -> Result<PathBuf, EndpointRunError> {
    crate::zo_companion::bundled_zo(resource_dir).ok_or(EndpointRunError::BundledZoMissing)
}

/// How long a turn may run: [`ZO_BOT_TURN_TIMEOUT_SECS`] on its own, and what
/// is left of the chain's time when a relay hop runs it.
pub(crate) fn turn_timeout(relay_deadline_ms: Option<i64>, now_ms: i64) -> Duration {
    let cap = Duration::from_secs(ZO_BOT_TURN_TIMEOUT_SECS);
    relay_deadline_ms.map_or(cap, |deadline| {
        let left = u64::try_from(deadline.saturating_sub(now_ms)).unwrap_or(0);
        cap.min(Duration::from_millis(left))
    })
}

/// The host the person typed, with its port when they gave one.
pub(crate) fn endpoint_host_label(base_url: &str) -> String {
    Url::parse(base_url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_string();
            Some(
                url.port()
                    .map_or(host.clone(), |port| format!("{host}:{port}")),
            )
        })
        .unwrap_or_else(|| "the endpoint".to_string())
}

/// The shared parent of every turn's home.
pub(crate) fn bot_zo_parent() -> PathBuf {
    std::env::temp_dir().join(BOT_ZO_PARENT_DIR)
}

/// Makes the shared parent exist and be the owner's alone (`0700` on Unix).
/// A link or a file standing there is refused, not followed.
pub(crate) fn ensure_bot_zo_parent(parent: &Path) -> io::Result<()> {
    match fs::symlink_metadata(parent) {
        Ok(meta) if !meta.is_dir() => {
            return Err(io::Error::other(
                "the bot home folder is not a plain directory",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(parent)?,
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Removes the `turn-*` homes under `parent` that a killed window left.
/// Only an instance that holds the single-instance lock sweeps: with the lock
/// bypassed another window may be running a turn in one of them. Returns how
/// many it removed.
pub(crate) fn sweep_stale_turn_homes(parent: &Path, single_instance_lock_held: bool) -> usize {
    if !single_instance_lock_held {
        return 0;
    }
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let named_a_turn = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TURN_HOME_PREFIX));
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !named_a_turn {
            continue;
        }
        // A link is removed as a link; what it points at is not ours.
        let gone = if kind.is_dir() {
            fs::remove_dir_all(entry.path())
        } else {
            fs::remove_file(entry.path())
        };
        removed += usize::from(gone.is_ok());
    }
    removed
}

/// The boot-time sweep of the real shared parent. Off the caller's thread.
pub(crate) fn sweep_at_boot(single_instance_lock_held: bool) {
    if !single_instance_lock_held {
        return;
    }
    let _ = thread::Builder::new()
        .name("zerocode-bot-zo-sweep".to_string())
        .spawn(move || {
            sweep_stale_turn_homes(&bot_zo_parent(), single_instance_lock_held);
        });
}

/// A turn's private home: the name is taken here, the directory is made by
/// `prepare_isolated_bot_zo_env` (which never reuses one), and dropping this
/// removes it — after success, failure, a timeout and a panic alike.
pub(crate) struct TempBotZoHome {
    path: PathBuf,
}

impl TempBotZoHome {
    pub(crate) fn create(parent: &Path) -> io::Result<Self> {
        ensure_bot_zo_parent(parent)?;
        Ok(Self {
            path: parent.join(format!("{TURN_HOME_PREFIX}{}", Uuid::new_v4())),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempBotZoHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The `Command` of one turn: the isolated launch, in a process group of its
/// own on Unix so that a stop reaches everything the turn started.
pub(crate) fn build_endpoint_turn_command(
    zo_binary: &Path,
    prepared: &PreparedBotZo,
) -> io::Result<Command> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut command = build_isolated_zo_launch(zo_binary, prepared, |program, env| {
        crate::proc::quiet_command_in_env(program, env)
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    Ok(command)
}

/// Runs one turn and gives its answer. `on_live`, when given, is called with
/// the turn's words so far each time they have grown, at most every
/// [`LIVE_GAP`], and once more when the turn has ended.
pub(crate) fn run_endpoint_bot_turn(
    turn: &EndpointTurn<'_>,
    on_live: Option<&mut dyn FnMut(&str)>,
    on_started: Option<&dyn Fn()>,
) -> Result<String, EndpointRunError> {
    let host = endpoint_host_label(&turn.endpoint.base_url);
    if stop_pressed(turn.cancel) {
        return Err(EndpointRunError::Cancelled);
    }
    if turn.timeout.is_zero() {
        return Err(EndpointRunError::EndpointTimedOut {
            host,
            timeout_secs: 0,
        });
    }
    // Declared first, so it is dropped last: the home goes after the turn's
    // process group has been waited for.
    let home = TempBotZoHome::create(turn.parent)
        .map_err(|error| EndpointRunError::Prepare(error.to_string()))?;
    let prepared = prepare_isolated_bot_zo_env(
        home.path(),
        BotZoEndpoint {
            name: PROVIDER_NAME,
            base_url: &turn.endpoint.base_url,
            model_id: &turn.endpoint.model_id,
            api_key: turn.api_key,
        },
    )
    .map_err(|error| EndpointRunError::Prepare(error.to_string()))?;
    let mut command = build_endpoint_turn_command(turn.zo_binary, &prepared)
        .map_err(|error| EndpointRunError::Prepare(error.to_string()))?;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let finished = {
        let (tap, chunks) = if on_live.is_some() {
            let (sender, receiver) = mpsc::channel();
            (Some(sender), Some(receiver))
        } else {
            (None, None)
        };
        let live = on_live.zip(chunks).map(|(on_live, chunks)| LiveText {
            chunks,
            said: String::new(),
            dirty: false,
            last_push: None,
            api_key: turn.api_key,
            on_live,
        });
        let mut running = RunningZo::start(command, tap)?;
        running.feed(turn.prompt);
        if let Some(started) = on_started {
            started();
        }
        running.drive(Instant::now() + turn.timeout, turn.cancel, live)
    };
    match finished {
        Finished::Exited(status, stdout, stderr) => {
            judge(status, &stdout, &stderr, &host, turn.api_key)
        }
        Finished::TimedOut => Err(EndpointRunError::EndpointTimedOut {
            host,
            timeout_secs: turn
                .timeout
                .as_millis()
                .div_ceil(1000)
                .try_into()
                .unwrap_or(u64::MAX),
        }),
        Finished::Lost(why) => Err(EndpointRunError::TurnFailed(why)),
        Finished::Cancelled => Err(EndpointRunError::Cancelled),
    }
}

fn stop_pressed(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

enum Finished {
    Exited(ExitStatus, Captured, Captured),
    TimedOut,
    Cancelled,
    Lost(String),
}

#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

#[derive(Clone, Copy)]
enum Keep {
    Head(usize),
    Tail(usize),
}

fn capture(
    mut source: impl Read + Send + 'static,
    keep: Keep,
    tap: Option<mpsc::Sender<String>>,
) -> mpsc::Receiver<Captured> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Captured::default();
        let mut chunk = [0_u8; 8192];
        let mut line = Vec::new();
        loop {
            let read = match source.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            if let Some(tap) = &tap {
                tap_words(&mut line, &chunk[..read], tap);
            }
            match keep {
                Keep::Head(limit) => {
                    let room = limit.saturating_sub(kept.bytes.len());
                    kept.bytes.extend_from_slice(&chunk[..read.min(room)]);
                    kept.truncated |= read > room;
                }
                Keep::Tail(limit) => {
                    kept.bytes.extend_from_slice(&chunk[..read]);
                    if kept.bytes.len() > limit {
                        let excess = kept.bytes.len() - limit;
                        kept.bytes.drain(..excess);
                        kept.truncated = true;
                    }
                }
            }
        }
        let _ = sender.send(kept);
    });
    receiver
}

/// Hands on the words of each `assistant_delta` line that `fresh` completes.
/// A line that is not JSON, or says anything else, is left to [`judge`].
fn tap_words(pending: &mut Vec<u8>, fresh: &[u8], tap: &mpsc::Sender<String>) {
    pending.extend_from_slice(fresh);
    while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
        let line: Vec<u8> = pending.drain(..=end).collect();
        if let Ok(record) = serde_json::from_slice::<Value>(&line)
            && record["type"].as_str() == Some("assistant_delta")
            && let Some(words) = record["text"].as_str()
        {
            let _ = tap.send(words.to_string());
        }
    }
    if pending.len() > LIVE_LINE_LIMIT {
        pending.clear();
    }
}

/// The words so far as the page may be told them: the key masked wherever it
/// stands whole, and what could still turn into the key — its beginning, at the
/// very end — held back until the next words say which.
fn shown_live(said: &str, api_key: Option<&str>) -> String {
    let Some(key) = api_key.filter(|key| !key.is_empty()) else {
        return said.to_string();
    };
    let masked = said.replace(key, "[key]");
    let held = (1..key.len())
        .rev()
        .filter(|len| key.is_char_boundary(*len))
        .find(|len| masked.ends_with(&key[..*len]))
        .unwrap_or(0);
    masked[..masked.len() - held].to_string()
}

/// A turn's words so far, as the page is told them while the turn writes.
struct LiveText<'a> {
    chunks: mpsc::Receiver<String>,
    said: String,
    /// Words that have come and have not been handed on yet.
    dirty: bool,
    last_push: Option<Instant>,
    api_key: Option<&'a str>,
    on_live: &'a mut dyn FnMut(&str),
}

impl LiveText<'_> {
    /// Takes what has been written since the last look and hands the whole on
    /// when [`LIVE_GAP`] has passed — or at once when `flush`: words that are
    /// not yet due wait for a later look and are never dropped.
    fn pump(&mut self, flush: bool) {
        while let Ok(words) = self.chunks.try_recv() {
            if self.said.len() < LIVE_LIMIT {
                self.said.push_str(&words);
            }
            self.dirty = true;
        }
        let due = self.last_push.is_none_or(|at| at.elapsed() >= LIVE_GAP);
        if self.dirty && (due || flush) {
            self.dirty = false;
            self.last_push = Some(Instant::now());
            let shown = shown_live(&self.said, self.api_key);
            (self.on_live)(&shown);
        }
    }
}

/// The started `zo`. Dropping it stops the whole process group it leads and
/// waits for it, so a panic cannot leave the turn running behind a home that
/// is about to be removed.
struct RunningZo {
    child: Child,
    reaped: bool,
    stdout: Option<mpsc::Receiver<Captured>>,
    stderr: Option<mpsc::Receiver<Captured>>,
    #[cfg(windows)]
    job: job::Job,
}

impl RunningZo {
    /// `tap`, when given, is sent the words of the standard output as they
    /// are written. The standard error is never tapped.
    fn start(
        mut command: Command,
        tap: Option<mpsc::Sender<String>>,
    ) -> Result<Self, EndpointRunError> {
        let mut child = command
            .spawn()
            .map_err(|error| EndpointRunError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        let job = match job::Job::new().and_then(|job| job.assign(&child).map(|()| job)) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(EndpointRunError::Spawn(error.to_string()));
            }
        };
        let stdout = child
            .stdout
            .take()
            .map(|pipe| capture(pipe, Keep::Head(STDOUT_LIMIT), tap));
        let stderr = child
            .stderr
            .take()
            .map(|pipe| capture(pipe, Keep::Tail(STDERR_TAIL), None));
        Ok(Self {
            child,
            reaped: false,
            stdout,
            stderr,
            #[cfg(windows)]
            job,
        })
    }

    /// Writes the prompt and closes standard input, from a thread so a prompt
    /// larger than the pipe cannot hold the turn's clock.
    fn feed(&mut self, prompt: &str) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let prompt = prompt.as_bytes().to_vec();
            thread::spawn(move || {
                let _ = stdin.write_all(&prompt);
            });
        }
    }

    fn drive(
        &mut self,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
        mut live: Option<LiveText<'_>>,
    ) -> Finished {
        loop {
            if let Some(live) = live.as_mut() {
                live.pump(false);
            }
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.reaped = true;
                    let stdout = Self::collect(self.stdout.take());
                    // The reader has finished: whatever it still had to say is in.
                    if let Some(live) = live.as_mut() {
                        live.pump(true);
                    }
                    return Finished::Exited(status, stdout, Self::collect(self.stderr.take()));
                }
                Ok(None) => {}
                Err(error) => {
                    self.stop(TERM_GRACE);
                    return Finished::Lost(format!("the turn could not be waited for: {error}"));
                }
            }
            if stop_pressed(cancel) {
                self.stop(TERM_GRACE);
                return Finished::Cancelled;
            }
            if Instant::now() >= deadline {
                self.stop(TERM_GRACE);
                return Finished::TimedOut;
            }
            thread::sleep(POLL);
        }
    }

    fn collect(receiver: Option<mpsc::Receiver<Captured>>) -> Captured {
        receiver
            .and_then(|receiver| receiver.recv_timeout(PIPE_GRACE).ok())
            .unwrap_or_default()
    }

    /// `SIGTERM` to the group, up to `grace` for it to go, `SIGKILL` for what
    /// is left, then the wait. On Windows the job ends everything at once.
    /// Returns once nothing of the turn is left, or when the waiting limits
    /// run out.
    fn stop(&mut self, grace: Duration) {
        #[cfg(unix)]
        {
            let group = self.child.id();
            let _ = crate::codex_queue::signal_process_group(group, libc::SIGTERM);
            if self.group_gone_within(group, grace) {
                return;
            }
            let _ = crate::codex_queue::signal_process_group(group, libc::SIGKILL);
            self.group_gone_within(group, REAP_LIMIT);
        }
        #[cfg(windows)]
        {
            let _ = grace;
            self.job.terminate();
            let until = Instant::now() + REAP_LIMIT;
            while !self.reaped && Instant::now() < until {
                self.reaped = matches!(self.child.try_wait(), Ok(Some(_)));
                thread::sleep(POLL);
            }
        }
    }

    /// Waits up to `limit` for the leader to be reaped and for no process of
    /// its group to remain: `kill(-group, 0)` answering `ESRCH`.
    #[cfg(unix)]
    fn group_gone_within(&mut self, group: u32, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while Instant::now() < until {
            self.reaped = self.reaped || matches!(self.child.try_wait(), Ok(Some(_)));
            if self.reaped && !crate::codex_queue::process_group_exists(group) {
                return true;
            }
            thread::sleep(POLL);
        }
        false
    }
}

impl Drop for RunningZo {
    fn drop(&mut self) {
        if !self.reaped {
            self.stop(TERM_GRACE);
        }
    }
}

/// The answer or the reason from what an exited `zo` printed.
fn judge(
    status: ExitStatus,
    stdout: &Captured,
    stderr: &Captured,
    host: &str,
    api_key: Option<&str>,
) -> Result<String, EndpointRunError> {
    let mut answer = None;
    let mut result = None;
    for line in stdout.bytes.split(|byte| *byte == b'\n') {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match record["type"].as_str() {
            Some("assistant") => answer = record["text"].as_str().map(str::to_owned),
            Some("result") => {
                result = Some((
                    record["status"].as_str() == Some("succeeded"),
                    record["error"].as_str().map(str::to_owned),
                ));
            }
            _ => {}
        }
    }
    let Some((succeeded, error)) = result else {
        let said = String::from_utf8_lossy(&stderr.bytes);
        return Err(EndpointRunError::TurnFailed(redacted(
            &format!("zo ended with {status} and gave no result: {}", said.trim()),
            api_key,
        )));
    };
    if succeeded && status.success() {
        if stdout.truncated {
            return Err(EndpointRunError::TurnFailed(
                "zo wrote more than the window keeps of one turn".to_string(),
            ));
        }
        return answer
            .filter(|text| !text.trim().is_empty())
            .ok_or(EndpointRunError::NoAnswer);
    }
    let error = error.unwrap_or_else(|| format!("zo ended with {status}"));
    if error.contains(UNREACHABLE_MARK) {
        return Err(EndpointRunError::EndpointUnreachable {
            host: host.to_string(),
        });
    }
    Err(EndpointRunError::TurnFailed(redacted(&error, api_key)))
}

/// `text` without the key, and short enough to hand back.
fn redacted(text: &str, api_key: Option<&str>) -> String {
    let text = api_key
        .filter(|key| !key.is_empty())
        .map_or_else(|| text.to_string(), |key| text.replace(key, "[key]"));
    text.chars().take(DETAIL_CHARS).collect()
}

#[cfg(windows)]
mod job {
    //! A job object that ends every process in it when it is closed or
    //! terminated: the Windows road to "nothing the turn started stays".

    use std::io;
    use std::os::windows::io::AsRawHandle as _;
    use std::process::Child;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows::core::PCWSTR;

    pub(super) struct Job(HANDLE);

    impl Job {
        pub(super) fn new() -> io::Result<Self> {
            // SAFETY: no attributes and no name; the handle is owned by `Job`
            // and closed in `Drop`.
            let handle =
                unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(io::Error::other)?;
            let job = Self(handle);
            // SAFETY: a zeroed limit block is a valid "no limits" value; only
            // the kill-on-close flag is set.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .map_err(io::Error::other)?;
            // SAFETY: `limits` outlives the call and `size` is its length.
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size,
                )
            }
            .map_err(io::Error::other)?;
            Ok(job)
        }

        pub(super) fn assign(&self, child: &Child) -> io::Result<()> {
            // SAFETY: the child's process handle is live while `child` is.
            unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }
                .map_err(io::Error::other)
        }

        pub(super) fn terminate(&self) {
            // SAFETY: ends the processes of our own job.
            let _ = unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closing the handle this struct owns.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_limit_is_five_minutes_alone_and_what_is_left_of_the_chain_inside_one() {
        let five_minutes = Duration::from_secs(ZO_BOT_TURN_TIMEOUT_SECS);
        assert_eq!(five_minutes, Duration::from_secs(300));
        assert_eq!(turn_timeout(None, 1_000), five_minutes);
        // Inside a relay the chain's own end is the limit: 120 s at most.
        assert_eq!(turn_timeout(Some(121_000), 1_000), Duration::from_secs(120));
        assert_eq!(
            turn_timeout(Some(46_500), 1_500),
            Duration::from_millis(45_000)
        );
        // Never longer than five minutes, even for a chain with more time.
        assert_eq!(turn_timeout(Some(10_000_000), 0), five_minutes);
        // A chain whose time has run out leaves none.
        assert_eq!(turn_timeout(Some(900), 1_000), Duration::ZERO);
        assert_eq!(turn_timeout(Some(1_000), 1_000), Duration::ZERO);
    }

    #[test]
    fn the_two_endpoint_failures_say_the_host_and_the_seconds_and_nothing_else() {
        assert_eq!(
            endpoint_host_label("http://127.0.0.1:11434/v1"),
            "127.0.0.1:11434"
        );
        assert_eq!(
            endpoint_host_label("https://models.example.com/v1"),
            "models.example.com"
        );
        assert_eq!(endpoint_host_label("http://[::1]:8080/v1"), "[::1]:8080");
        assert_eq!(endpoint_host_label("not a url"), "the endpoint");

        let unreachable = EndpointRunError::EndpointUnreachable {
            host: "127.0.0.1:11434".to_string(),
        };
        assert_eq!(
            unreachable.token().as_deref(),
            Some("endpoint_unreachable 127.0.0.1:11434")
        );
        let late = EndpointRunError::EndpointTimedOut {
            host: "127.0.0.1:11434".to_string(),
            timeout_secs: 45,
        };
        assert_eq!(
            late.token().as_deref(),
            Some("endpoint_timed_out 45 127.0.0.1:11434")
        );
        assert_eq!(late.words(), "endpoint_timed_out 45 127.0.0.1:11434");
        for other in [
            EndpointRunError::BundledZoMissing,
            EndpointRunError::Prepare("x".to_string()),
            EndpointRunError::Spawn("x".to_string()),
            EndpointRunError::TurnFailed("x".to_string()),
            EndpointRunError::NoAnswer,
        ] {
            assert_eq!(other.token(), None);
            assert!(!other.words().is_empty());
        }
    }

    #[test]
    fn only_the_bundled_zo_is_ever_the_executable() {
        assert_eq!(bundled_zo(None), Err(EndpointRunError::BundledZoMissing));
        let resources = tempfile::tempdir().expect("resources");
        assert_eq!(
            bundled_zo(Some(resources.path())),
            Err(EndpointRunError::BundledZoMissing),
            "an empty bundle has no zo, and none is looked for anywhere else"
        );
        fs::create_dir_all(resources.path().join("bin")).expect("bin");
        fs::write(resources.path().join("bin/zo"), b"").expect("zo");
        assert_eq!(
            bundled_zo(Some(resources.path())),
            Ok(resources.path().join("bin").join("zo"))
        );
    }

    #[test]
    fn a_sweep_without_the_single_instance_lock_touches_nothing_and_with_it_only_turn_homes() {
        let parent = tempfile::tempdir().expect("injected parent");
        let stale = [
            format!("turn-{}", Uuid::new_v4()),
            format!("turn-{}", Uuid::new_v4()),
        ];
        for name in &stale {
            let home = parent.path().join(name);
            fs::create_dir_all(home.join(".zo")).expect("stale home");
            fs::write(home.join(".zo/settings.json"), b"{}").expect("stale file");
        }
        fs::create_dir(parent.path().join("keep-this-folder")).expect("other folder");
        fs::write(parent.path().join("turnip.txt"), b"x").expect("other file");

        assert_eq!(sweep_stale_turn_homes(parent.path(), false), 0);
        for name in &stale {
            assert!(parent.path().join(name).is_dir(), "{name} must stay");
        }

        assert_eq!(sweep_stale_turn_homes(parent.path(), true), 2);
        for name in &stale {
            assert!(!parent.path().join(name).exists(), "{name} must go");
        }
        assert!(parent.path().join("keep-this-folder").is_dir());
        assert!(parent.path().join("turnip.txt").is_file());
        assert_eq!(sweep_stale_turn_homes(parent.path(), true), 0);
        assert_eq!(
            sweep_stale_turn_homes(&parent.path().join("missing"), true),
            0
        );
    }

    #[cfg(unix)]
    mod running {
        use std::collections::BTreeMap;
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::process::ExitStatusExt as _;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        use super::*;
        use crate::codex_queue::process_group_exists;

        const PROMPT: &str = "Reply with the fixture answer.";
        const KEY: &str = "sk-fixture-endpoint-value";
        const SUCCEEDED: &str = r#"printf '%s\n' '{"type":"result","status":"succeeded","error":null,"output_validated":true}'"#;

        fn endpoint() -> BotCustomEndpoint {
            BotCustomEndpoint {
                base_url: "http://127.0.0.1:11434/v1".to_string(),
                model_id: "qwen2.5-coder:14b".to_string(),
            }
        }

        /// A stand-in for the bundled `zo`: a script that ignores its
        /// arguments. It runs under the turn's replacement `PATH` (an empty
        /// folder), so every tool it uses is a shell builtin or has its full
        /// path.
        fn fake_zo(dir: &Path, name: &str, body: &str) -> PathBuf {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake zo");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .expect("make fake zo executable");
            path
        }

        fn run(
            parent: &Path,
            zo: &Path,
            api_key: Option<&str>,
            timeout: Duration,
        ) -> Result<String, EndpointRunError> {
            run_endpoint_bot_turn(
                &EndpointTurn {
                    zo_binary: zo,
                    parent,
                    endpoint: &endpoint(),
                    api_key,
                    prompt: PROMPT,
                    timeout,
                    cancel: None,
                },
                None,
                None,
            )
        }

        fn turn_homes(parent: &Path) -> Vec<String> {
            fs::read_dir(parent)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter_map(|entry| entry.file_name().into_string().ok())
                        .filter(|name| name.starts_with("turn-"))
                        .collect()
                })
                .unwrap_or_default()
        }

        /// A loaded machine may take seconds to start the script that writes it.
        fn written_number(path: &Path) -> i32 {
            for _ in 0..3_000 {
                if let Ok(text) = fs::read_to_string(path)
                    && let Ok(number) = text.trim().parse()
                {
                    return number;
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("{} was never written", path.display());
        }

        /// Whether the process exists. A process already ended that its
        /// parent has not collected yet still answers, so the answer is waited
        /// for briefly.
        fn gone(pid: i32) -> bool {
            for _ in 0..200 {
                let exists = crate::proc::quiet_command("/bin/kill")
                    .args(["-0", &pid.to_string()])
                    .output()
                    .expect("run kill")
                    .status
                    .success();
                if !exists {
                    return true;
                }
                thread::sleep(Duration::from_millis(10));
            }
            false
        }

        fn group_of(pid: i32) -> u32 {
            u32::try_from(pid).expect("a pid")
        }

        fn endpoint_home(parent: &Path) -> (TempBotZoHome, PreparedBotZo) {
            let home = TempBotZoHome::create(parent).expect("home");
            let prepared = prepare_isolated_bot_zo_env(
                home.path(),
                BotZoEndpoint {
                    name: PROVIDER_NAME,
                    base_url: "http://127.0.0.1:11434/v1",
                    model_id: "m",
                    api_key: Some(KEY),
                },
            )
            .expect("prepare");
            (home, prepared)
        }

        fn start(zo: &Path, prepared: &PreparedBotZo) -> RunningZo {
            let mut command = build_endpoint_turn_command(zo, prepared).expect("command");
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            RunningZo::start(command, None).expect("start")
        }

        #[test]
        fn a_turn_is_fed_on_stdin_and_the_key_rides_only_in_the_bound_variable() {
            let dir = tempfile::tempdir().expect("scratch");
            let body = r#"IFS= read -r line
printf '{"type":"assistant","text":"stdin=%s argv=%s key=%s"}\n' "$line" "$*" "$ZEROCODE_ROUTER_ISOLATED_BOT"
@SUCCEEDED@"#
                .replace("@SUCCEEDED@", SUCCEEDED);
            let zo = fake_zo(dir.path(), "zo-echo", &body);
            let parent = dir.path().join("parent");
            let answer = run(&parent, &zo, Some(KEY), Duration::from_secs(10)).expect("answer");
            assert!(
                answer.starts_with(&format!("stdin={PROMPT} argv=")),
                "{answer}"
            );
            assert!(
                answer.ends_with(&format!(" key={KEY}")),
                "the child sees the key"
            );
            let argv = answer
                .split_once(" argv=")
                .and_then(|(_, rest)| rest.rsplit_once(" key="))
                .map(|(argv, _)| argv)
                .expect("argv");
            assert!(
                !argv.contains(KEY) && !argv.contains(PROMPT),
                "argv: {argv}"
            );
            assert!(argv.contains("--prompt-file -"), "argv: {argv}");
            assert!(
                argv.contains("--allowed-tools mcp__bot_isolation__disabled"),
                "argv: {argv}"
            );

            let keyless = run(&parent, &zo, None, Duration::from_secs(10)).expect("keyless");
            assert!(keyless.ends_with(" key="), "no key, no variable: {keyless}");
        }

        #[test]
        fn a_slow_stream_inside_the_limit_is_read_to_its_end() {
            let dir = tempfile::tempdir().expect("scratch");
            let body = r#"IFS= read -r line
printf '%s\n' '{"type":"assistant_delta","text":"slow"}'
/bin/sleep 2
printf '%s\n' '{"type":"assistant","text":"slow answer"}'
@SUCCEEDED@"#
                .replace("@SUCCEEDED@", SUCCEEDED);
            let zo = fake_zo(dir.path(), "zo-slow", &body);
            let parent = dir.path().join("parent");
            let started = Instant::now();
            // The gap is two seconds; the limit leaves a busy machine time to start the program.
            let answer = run(&parent, &zo, None, Duration::from_secs(30));
            assert_eq!(answer.as_deref(), Ok("slow answer"));
            assert!(started.elapsed() >= Duration::from_secs(2));
            assert_eq!(turn_homes(&parent), Vec::<String>::new());
        }

        #[test]
        fn how_a_turn_ends_decides_its_error_and_its_home_is_gone_every_time() {
            let dir = tempfile::tempdir().expect("scratch");
            let parent = dir.path().join("parent");
            let failed = |error: &str| {
                r#"IFS= read -r line
printf '%s\n' '{"type":"result","status":"failed","error":"@ERROR@","output_validated":false}'
exit 1"#
                    .replace("@ERROR@", error)
            };
            let closed = "runtime: provider transport: api failed after 3 attempts: http error: error sending request for url (http://127.0.0.1:55030/v1/chat/completions)";
            let server = "runtime: provider transport: api failed after 6 attempts: api returned 500 Internal Server Error (api_error): fixture endpoint error";
            let cases = [
                (
                    "closed",
                    failed(closed),
                    Err(EndpointRunError::EndpointUnreachable {
                        host: "127.0.0.1:11434".to_string(),
                    }),
                ),
                (
                    "server",
                    failed(server),
                    Err(EndpointRunError::TurnFailed(server.to_string())),
                ),
                (
                    "silent",
                    "IFS= read -r line\nexit 3".to_string(),
                    Err(EndpointRunError::TurnFailed(
                        "zo ended with exit status: 3 and gave no result: ".to_string(),
                    )),
                ),
                (
                    "no-answer",
                    format!("IFS= read -r line\n{SUCCEEDED}"),
                    Err(EndpointRunError::NoAnswer),
                ),
            ];
            for (name, body, expected) in cases {
                let zo = fake_zo(dir.path(), name, &body);
                assert_eq!(
                    run(&parent, &zo, None, Duration::from_secs(10)),
                    expected,
                    "{name}"
                );
                assert_eq!(turn_homes(&parent), Vec::<String>::new(), "{name}");
            }
            // Never started at all.
            let missing = dir.path().join("not-a-zo");
            assert!(matches!(
                run(&parent, &missing, None, Duration::from_secs(10)),
                Err(EndpointRunError::Spawn(_))
            ));
            assert_eq!(turn_homes(&parent), Vec::<String>::new(), "spawn failed");
            // No time at all is a timeout before anything is made.
            let zo = fake_zo(dir.path(), "never-run", "exit 0");
            assert_eq!(
                run(&parent, &zo, None, Duration::ZERO),
                Err(EndpointRunError::EndpointTimedOut {
                    host: "127.0.0.1:11434".to_string(),
                    timeout_secs: 0
                })
            );
            assert_eq!(turn_homes(&parent), Vec::<String>::new());
        }

        #[test]
        fn the_words_of_a_failed_turn_never_carry_the_key() {
            let dir = tempfile::tempdir().expect("scratch");
            let body = r#"IFS= read -r line
printf '%s\n' '{"type":"result","status":"failed","error":"api returned 401: bad key @KEY@ for this route","output_validated":false}'
exit 1"#
                .replace("@KEY@", KEY);
            let zo = fake_zo(dir.path(), "zo-echo-key", &body);
            let parent = dir.path().join("parent");
            let Err(EndpointRunError::TurnFailed(said)) =
                run(&parent, &zo, Some(KEY), Duration::from_secs(10))
            else {
                panic!("a failed turn");
            };
            assert_eq!(said, "api returned 401: bad key [key] for this route");
        }

        /// The words come out while the turn is still writing, with the key
        /// masked — a key written in two pieces never shows, not even its
        /// beginning — and nothing `zo` said on its standard error, in its
        /// thinking, or as anything but a delta ever does.
        #[test]
        fn a_turn_hands_its_words_on_as_they_are_written_and_never_the_key_or_stderr() {
            let dir = tempfile::tempdir().expect("scratch");
            let finished = dir.path().join("finished");
            let body = r#"IFS= read -r line
printf '%s\n' '{"type":"assistant_delta","text":"Hel"}'
/bin/sleep 1
printf '%s\n' '{"type":"reasoning","text":"PRIVATE-THOUGHT"}'
printf '%s\n' 'STDOUT-NOISE that is not json'
printf '%s\n' 'SECRET-STDERR-LINE' >&2
printf '%s\n' '{"type":"assistant_delta","text":"lo, the key is sk-fixt"}'
/bin/sleep 1
printf '%s\n' '{"type":"assistant_delta","text":"ure-endpoint-value ok"}'
/bin/sleep 1
printf '%s\n' '{"type":"assistant","text":"Hello, the key is sk-fixture-endpoint-value ok"}'
@SUCCEEDED@
echo done > '@FINISHED@'"#
                .replace("@SUCCEEDED@", SUCCEEDED)
                .replace("@FINISHED@", &finished.display().to_string());
            let zo = fake_zo(dir.path(), "zo-live", &body);
            let parent = dir.path().join("parent");
            let mut seen: Vec<(String, bool)> = Vec::new();
            let mut on_live = |live: &str| seen.push((live.to_string(), finished.exists()));
            let answer = run_endpoint_bot_turn(
                &EndpointTurn {
                    zo_binary: &zo,
                    parent: &parent,
                    endpoint: &endpoint(),
                    api_key: Some(KEY),
                    prompt: PROMPT,
                    timeout: Duration::from_secs(30),
                    cancel: None,
                },
                Some(&mut on_live),
                Some(&|| assert!(!finished.exists())),
            );
            assert_eq!(
                answer.as_deref(),
                Ok("Hello, the key is sk-fixture-endpoint-value ok")
            );

            // The first words came while the turn was still going.
            assert_eq!(seen[0], ("Hel".to_string(), false), "{seen:?}");
            assert!(seen.len() >= 3, "{seen:?}");
            let shown: Vec<&str> = seen.iter().map(|(text, _)| text.as_str()).collect();
            assert_eq!(
                shown.last().copied(),
                Some("Hello, the key is [key] ok"),
                "{shown:?}"
            );
            for text in &shown {
                assert!(!text.contains(KEY), "the key was shown: {text}");
                assert!(
                    !text.contains("sk-"),
                    "the key's beginning was shown: {text}"
                );
                for private in ["PRIVATE-THOUGHT", "SECRET-STDERR-LINE", "STDOUT-NOISE"] {
                    assert!(!text.contains(private), "{private} was shown: {text}");
                }
            }
            assert_eq!(turn_homes(&parent), Vec::<String>::new());

            // Without a listener the turn runs as it always did.
            let plain = run(&parent, &zo, Some(KEY), Duration::from_secs(30));
            assert!(plain.is_ok());
        }

        #[test]
        fn words_are_handed_on_no_faster_than_the_page_takes_them_and_none_are_dropped() {
            let (sender, chunks) = mpsc::channel();
            let mut calls: Vec<String> = Vec::new();
            let mut sink = |live: &str| calls.push(live.to_string());
            let mut live = LiveText {
                chunks,
                said: String::new(),
                dirty: false,
                last_push: None,
                api_key: None,
                on_live: &mut sink,
            };
            let began = Instant::now();
            for n in 0..200 {
                sender.send(format!("{n},")).expect("send");
                live.pump(false);
                thread::sleep(Duration::from_millis(1));
            }
            live.pump(true);
            drop(live);
            let elapsed_ms = usize::try_from(began.elapsed().as_millis()).expect("ms");
            assert!(calls.len() >= 2, "{calls:?}");
            assert!(
                calls.len() <= elapsed_ms / 33 + 2,
                "{} calls in {elapsed_ms} ms",
                calls.len()
            );
            let all: String = (0..200).map(|n| format!("{n},")).collect();
            assert_eq!(calls.last(), Some(&all), "the last call carries every word");
            for pair in calls.windows(2) {
                assert!(pair[1].starts_with(&pair[0]), "{pair:?}");
            }
        }

        #[test]
        fn the_key_is_masked_whole_and_its_beginning_is_held_back() {
            assert_eq!(shown_live("no key here", Some(KEY)), "no key here");
            assert_eq!(shown_live("any words", None), "any words");
            assert_eq!(shown_live("any words", Some("")), "any words");
            assert_eq!(
                shown_live("is sk-fixture-endpoint-value.", Some(KEY)),
                "is [key]."
            );
            assert_eq!(
                shown_live(
                    "is sk-fixture-endpoint-value and sk-fixture-endpoint-value",
                    Some(KEY)
                ),
                "is [key] and [key]"
            );
            for cut in 1..KEY.len() {
                assert_eq!(
                    shown_live(&format!("is {}", &KEY[..cut]), Some(KEY)),
                    "is ",
                    "the first {cut} characters of the key"
                );
            }
            // Only the key's own beginning is held; other words at the end stay.
            assert_eq!(
                shown_live("is sk-fixture-other", Some(KEY)),
                "is sk-fixture-other"
            );
            // A key of wider characters is cut at character boundaries.
            let wide = "열쇠값열쇠";
            assert_eq!(shown_live("비밀: 열쇠값열", Some(wide)), "비밀: ");
            assert_eq!(shown_live("비밀: 열쇠값열쇠.", Some(wide)), "비밀: [key].");
        }

        /// The person's Stop ends the turn they pressed it on, group and home
        /// with it, long before its own limit — and gives no answer, though the
        /// turn had already said part of one.
        #[test]
        fn a_stopped_turn_ends_its_whole_group_and_keeps_nothing_it_said() {
            let dir = tempfile::tempdir().expect("scratch");
            let leader_file = dir.path().join("leader.pid");
            let child_file = dir.path().join("child.pid");
            let body = r#"IFS= read -r line
echo $$ > '@LEADER@'
/bin/sleep 600 &
echo $! > '@CHILD@'
printf '%s\n' '{"type":"assistant_delta","text":"half an ans"}'
wait"#
                .replace("@LEADER@", &leader_file.display().to_string())
                .replace("@CHILD@", &child_file.display().to_string());
            let zo = fake_zo(dir.path(), "zo-stopped", &body);
            let parent = dir.path().join("parent");
            let stop = AtomicBool::new(false);
            let (outcome, took) = thread::scope(|scope| {
                let turn = scope.spawn(|| {
                    run_endpoint_bot_turn(
                        &EndpointTurn {
                            zo_binary: &zo,
                            parent: &parent,
                            endpoint: &endpoint(),
                            api_key: None,
                            prompt: PROMPT,
                            timeout: Duration::from_secs(300),
                            cancel: Some(&stop),
                        },
                        None,
                        None,
                    )
                });
                // The turn is up and has said its half before the press.
                written_number(&child_file);
                let pressed = Instant::now();
                stop.store(true, Ordering::Release);
                (turn.join().expect("the turn's thread"), pressed.elapsed())
            });
            assert_eq!(outcome, Err(EndpointRunError::Cancelled));
            assert!(took < Duration::from_secs(30), "{took:?}");
            let leader = written_number(&leader_file);
            let child = written_number(&child_file);
            assert!(
                !process_group_exists(group_of(leader)),
                "nothing of the turn is left"
            );
            assert!(gone(leader) && gone(child));
            assert_eq!(turn_homes(&parent), Vec::<String>::new());
        }

        #[test]
        fn a_stop_pressed_before_the_turn_starts_starts_nothing() {
            let dir = tempfile::tempdir().expect("scratch");
            let marker = dir.path().join("ran");
            let zo = fake_zo(
                dir.path(),
                "zo-never",
                &format!("echo ran > '{}'", marker.display()),
            );
            let parent = dir.path().join("parent");
            let stop = AtomicBool::new(true);
            let outcome = run_endpoint_bot_turn(
                &EndpointTurn {
                    zo_binary: &zo,
                    parent: &parent,
                    endpoint: &endpoint(),
                    api_key: None,
                    prompt: PROMPT,
                    timeout: Duration::from_secs(10),
                    cancel: Some(&stop),
                },
                None,
                Some(&|| panic!("a cancelled bot cannot announce a start")),
            );
            assert_eq!(outcome, Err(EndpointRunError::Cancelled));
            assert!(!marker.exists(), "the turn's zo was never started");
            assert_eq!(turn_homes(&parent), Vec::<String>::new());
        }

        #[test]
        fn a_hanging_turn_is_stopped_with_its_whole_group_and_its_home_goes_after_it() {
            let dir = tempfile::tempdir().expect("scratch");
            let log = dir.path().join("log");
            let leader_file = dir.path().join("leader.pid");
            let child_file = dir.path().join("child.pid");
            // On SIGTERM the turn takes 0.4 s to leave and looks, as it goes,
            // for the home it is running in.
            let body = r#"IFS= read -r line
echo $$ > '@LEADER@'
/bin/sleep 600 &
echo $! > '@CHILD@'
trap '/bin/sleep 0.4; if [ -d "$HOME" ]; then echo home-there >> "@LOG@"; else echo home-gone >> "@LOG@"; fi; exit 0' TERM
wait"#
                .replace("@LEADER@", &leader_file.display().to_string())
                .replace("@CHILD@", &child_file.display().to_string())
                .replace("@LOG@", &log.display().to_string());
            let zo = fake_zo(dir.path(), "zo-hang", &body);
            let parent = dir.path().join("parent");
            let started = Instant::now();
            // Long enough for a loaded machine to start the script and set its trap
            // before the limit runs out; the stop is what is under test, not the speed.
            let outcome = run(&parent, &zo, None, Duration::from_secs(5));
            assert_eq!(
                outcome,
                Err(EndpointRunError::EndpointTimedOut {
                    host: "127.0.0.1:11434".to_string(),
                    timeout_secs: 5
                })
            );
            // Far under the 600 s its child would sleep: the stop does not wait for it.
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{:?}",
                started.elapsed()
            );

            let leader = written_number(&leader_file);
            let child = written_number(&child_file);
            assert!(
                !process_group_exists(group_of(leader)),
                "kill(-pgid, 0) must say ESRCH: nothing of the turn is left"
            );
            assert!(gone(leader), "the leader is gone");
            assert!(gone(child), "what the turn started is gone");
            assert_eq!(
                fs::read_to_string(&log).expect("the trap ran").trim(),
                "home-there",
                "the home was still there while the turn was stopping"
            );
            assert_eq!(turn_homes(&parent), Vec::<String>::new(), "and gone after");
        }

        #[test]
        fn a_group_that_ignores_sigterm_is_killed_after_the_grace() {
            let dir = tempfile::tempdir().expect("scratch");
            let leader_file = dir.path().join("leader.pid");
            let child_file = dir.path().join("child.pid");
            let body = r#"trap '' TERM
echo $$ > '@LEADER@'
/bin/sleep 600 &
echo $! > '@CHILD@'
wait"#
                .replace("@LEADER@", &leader_file.display().to_string())
                .replace("@CHILD@", &child_file.display().to_string());
            let zo = fake_zo(dir.path(), "zo-stubborn", &body);
            let (_home, prepared) = endpoint_home(&dir.path().join("parent"));
            let mut running = start(&zo, &prepared);
            let leader = written_number(&leader_file);
            let child = written_number(&child_file);
            assert!(process_group_exists(group_of(leader)));

            let started = Instant::now();
            running.stop(Duration::from_millis(300));
            assert!(running.reaped, "the leader was waited for");
            assert!(
                started.elapsed() >= Duration::from_millis(300),
                "the grace was given"
            );
            assert!(started.elapsed() < Duration::from_secs(30));
            assert!(!process_group_exists(group_of(leader)));
            assert!(gone(leader) && gone(child));
        }

        #[test]
        fn a_panic_in_the_middle_of_a_turn_stops_the_group_and_removes_the_home() {
            let dir = tempfile::tempdir().expect("scratch");
            let leader_file = dir.path().join("leader.pid");
            let body = r#"echo $$ > '@LEADER@'
/bin/sleep 600 &
wait"#
                .replace("@LEADER@", &leader_file.display().to_string());
            let zo = fake_zo(dir.path(), "zo-panic", &body);
            let parent = dir.path().join("parent");
            let seen = std::sync::Mutex::new(None);
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                let (home, prepared) = endpoint_home(&parent);
                let _running = start(&zo, &prepared);
                let leader = written_number(&leader_file);
                *seen.lock().expect("lock") = Some((home.path().to_path_buf(), leader));
                assert!(home.path().is_dir());
                panic!("a turn that dies half way");
            }));
            assert!(panicked.is_err());
            let (home_path, leader) = seen.lock().expect("lock").take().expect("seen");
            assert!(!home_path.exists(), "the home goes with the panic");
            assert!(!process_group_exists(group_of(leader)));
            assert!(gone(leader));
            assert_eq!(turn_homes(&parent), Vec::<String>::new());
        }

        #[test]
        fn the_parent_folder_is_private_and_a_link_or_file_is_refused() {
            let dir = tempfile::tempdir().expect("scratch");
            let parent = dir.path().join("zerocode-bot-zo");
            ensure_bot_zo_parent(&parent).expect("created");
            let mode = |path: &Path| fs::metadata(path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode(&parent), 0o700);

            // A folder that was made loose is tightened, not trusted.
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).expect("loosen");
            ensure_bot_zo_parent(&parent).expect("tightened");
            assert_eq!(mode(&parent), 0o700);

            let home = TempBotZoHome::create(&parent).expect("home name");
            assert!(home.path().starts_with(&parent));
            assert!(
                home.path()
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("turn-")
                        && Uuid::parse_str(&name["turn-".len()..]).is_ok())
            );

            let file = dir.path().join("a-file");
            fs::write(&file, b"x").expect("file");
            assert!(ensure_bot_zo_parent(&file).is_err());
            let victim = dir.path().join("victim");
            fs::create_dir(&victim).expect("victim");
            fs::set_permissions(&victim, fs::Permissions::from_mode(0o755)).expect("victim mode");
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&victim, &link).expect("link");
            assert!(ensure_bot_zo_parent(&link).is_err());
            assert_eq!(
                mode(&victim),
                0o755,
                "what the link points at is left alone"
            );
        }

        #[test]
        fn a_sweep_removes_a_link_named_for_a_turn_and_not_what_it_points_at() {
            let dir = tempfile::tempdir().expect("scratch");
            let parent = dir.path().join("parent");
            fs::create_dir(&parent).expect("parent");
            let victim = dir.path().join("victim");
            fs::create_dir(&victim).expect("victim");
            fs::write(victim.join("precious"), b"x").expect("precious");
            std::os::unix::fs::symlink(&victim, parent.join("turn-link")).expect("link");
            assert_eq!(sweep_stale_turn_homes(&parent, true), 1);
            assert!(!parent.join("turn-link").exists());
            assert!(victim.join("precious").is_file());
        }

        const MARK: &str = "ZEROCODE_BOT_ENDPOINT_ENV_PROOF";
        const HOSTILE: &[&str] = &[
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "ZO_CUSTOM_PROVIDERS",
            "ZEROCODE_SECOND_BRAIN",
            "ZO_ENABLE_TELEMETRY",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "ZEROCODE_ROUTER_ISOLATED_BOT",
        ];

        /// Runs again as a child of the test itself with a hostile
        /// environment, so nothing here has to change this process's own.
        #[test]
        fn the_real_command_sees_exactly_the_prepared_environment() {
            if std::env::var_os(MARK).is_none() {
                let mut again =
                    crate::proc::quiet_command(std::env::current_exe().expect("this test binary"));
                again.args([
                    "--exact",
                    "bots_zo_endpoint::tests::running::the_real_command_sees_exactly_the_prepared_environment",
                    "--nocapture",
                    "--test-threads=1",
                ]);
                again.env(MARK, "1");
                for name in HOSTILE {
                    again.env(name, "hostile-parent-value");
                }
                let out = again.output().expect("run the test again");
                let said = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(out.status.success(), "{said}");
                assert!(
                    said.contains("1 passed"),
                    "the inner test did not run: {said}"
                );
                return;
            }

            let dir = tempfile::tempdir().expect("scratch");
            // The stand-in prints the environment it was given, less the four
            // names a shell makes for itself and no replacement environment
            // has.
            let print_env = fake_zo(
                dir.path(),
                "zo-env",
                "exec /usr/bin/env -u PWD -u SHLVL -u OLDPWD -u _",
            );
            let (_home, prepared) = endpoint_home(&dir.path().join("parent"));
            for name in HOSTILE {
                assert!(std::env::var_os(name).is_some(), "the parent lacks {name}");
            }
            let expected: BTreeMap<String, String> = prepared
                .environment()
                .map(|(name, value)| (name.to_string(), value.to_string_lossy().into_owned()))
                .collect();
            for shell_made in ["PWD", "SHLVL", "OLDPWD", "_"] {
                assert!(!expected.contains_key(shell_made));
            }
            let out = build_endpoint_turn_command(&print_env, &prepared)
                .expect("command")
                .output()
                .expect("run the stand-in");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let seen: BTreeMap<String, String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            assert_eq!(
                seen, expected,
                "the child's environment is the prepared one"
            );
            assert!(
                !seen.contains_key(zerocode_core::second_brain::VAULT_ENV),
                "an endpoint bot's zo is never told where the second brain is"
            );
            assert_eq!(
                seen.get("ZEROCODE_ROUTER_ISOLATED_BOT").map(String::as_str),
                Some(KEY)
            );
        }

        #[test]
        fn the_judging_of_an_exited_turn_reads_the_last_answer_and_the_result_only() {
            let success = ExitStatus::from_raw(0);
            let failure = ExitStatus::from_raw(1 << 8);
            let said = |lines: &[&str]| Captured {
                bytes: lines.join("\n").into_bytes(),
                truncated: false,
            };
            let ok = said(&[
                r#"{"type":"user","text":"hi"}"#,
                r#"{"type":"assistant","text":"first"}"#,
                "not json at all",
                r#"{"type":"assistant","text":"final answer"}"#,
                r#"{"type":"result","status":"succeeded","error":null}"#,
            ]);
            let none = Captured::default();
            assert_eq!(
                judge(success, &ok, &none, "h", None),
                Ok("final answer".to_string())
            );
            // A success the process did not exit cleanly after is not one.
            assert!(judge(failure, &ok, &none, "h", None).is_err());
            // Output cut at the limit is not trusted as complete.
            let cut = Captured {
                truncated: true,
                ..said(&[
                    r#"{"type":"assistant","text":"partial"}"#,
                    r#"{"type":"result","status":"succeeded","error":null}"#,
                ])
            };
            assert!(matches!(
                judge(success, &cut, &none, "h", None),
                Err(EndpointRunError::TurnFailed(_))
            ));
            // A blank answer is none.
            let blank = said(&[
                r#"{"type":"assistant","text":"  "}"#,
                r#"{"type":"result","status":"succeeded","error":null}"#,
            ]);
            assert_eq!(
                judge(success, &blank, &none, "h", None),
                Err(EndpointRunError::NoAnswer)
            );
        }
    }
}
