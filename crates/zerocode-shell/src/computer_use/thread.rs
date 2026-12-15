//! A provider that lives on its own thread, spoken to over a channel.
//!
//! The Windows provider is COM: its objects belong to the thread that made
//! them, some of its calls block on the target app, and a hung target must
//! not hang the window. So the provider runs on one dedicated thread and the
//! session talks to it through a request channel with a deadline. A request
//! that outlives its deadline is a transport failure — the session is
//! dropped, this thread is left to finish its call and exit on its own, and
//! the next request stands a fresh one. That is the in-process spelling of
//! "the helper stopped answering, launch another".
//!
//! Nothing here is Windows-specific: the handler is a trait, so the thread's
//! lifecycle — start, answer, time out, crash, end — is tested on every
//! platform with a fake handler.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;
use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};

use super::session::SessionFailure;
use super::{CapturedRequestScope, ComputerUseError, guard, input_policy};

/// How long a provider may take to stand up before the session gives up.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// What the thread runs.
pub(super) trait Handler: 'static {
    fn handle(&mut self, method: &str, params: Value) -> Result<Value, ComputerUseError>;
}

enum Answer {
    Provider(Result<Value, ComputerUseError>),
    /// The transport deadline passed before the handler could start.
    TimedOut,
    /// The handler panicked; the thread is ending.
    Crashed(String),
}

struct Request {
    method: String,
    params: Value,
    reply: mpsc::Sender<Answer>,
    context: RequestContext,
}

struct RequestContext {
    policy: input_policy::RequestPolicy,
    scope: Option<CapturedRequestScope>,
    input_generation: Option<u64>,
    expires_at: Instant,
}

impl RequestContext {
    fn dispatch(self, handle: impl FnOnce() -> Result<Value, ComputerUseError>) -> Answer {
        // Only the captured values cross threads. Both guards are dropped
        // here before the next request, even on refusal or panic.
        let _policy = input_policy::enter_captured(self.policy);
        let _scope = self.scope.as_ref().map(super::enter_captured_request_scope);
        let ready = self.before_dispatch();
        if Instant::now() >= self.expires_at {
            return Answer::TimedOut;
        }
        Answer::Provider(ready.and_then(|()| handle()))
    }

    fn before_dispatch(&self) -> Result<(), ComputerUseError> {
        // A passive read (including status and receipt collection) needs no
        // input grant. A look that restores a window can change focus.
        let Some(generation) = self.input_generation else {
            return Ok(());
        };
        if self
            .scope
            .as_ref()
            .is_some_and(CapturedRequestScope::is_ended)
        {
            return Err(super::ended_before_input());
        }
        // The caller's policy may predate this queue. Also cover calls that
        // arrived without a policy generation, including background input.
        if guard::stop_generation() != generation {
            return Err(input_policy::revoked().with_delivery(Some(NOT_DELIVERED)));
        }
        input_policy::ensure_current().map_err(|error| error.with_delivery(Some(NOT_DELIVERED)))
    }
}

/// One provider thread. Dropping it closes the channel; the thread returns
/// from its next `recv` and drops the handler on its own thread — which is
/// the only thread a COM object may be released on.
pub(super) struct ProviderThread {
    requests: mpsc::Sender<Request>,
}

impl ProviderThread {
    /// Stand the thread up and wait for its handler to be ready. `factory`
    /// runs ON the new thread, so thread-affine initialisation (COM) happens
    /// where the handler will live.
    pub(super) fn spawn<H: Handler>(
        name: &'static str,
        factory: impl FnOnce() -> Result<H, ComputerUseError> + Send + 'static,
    ) -> Result<Self, ComputerUseError> {
        let (requests, inbox) = mpsc::channel::<Request>();
        let (ready, readiness) = mpsc::channel::<Result<(), ComputerUseError>>();
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let mut handler = match factory() {
                    Ok(handler) => {
                        let _ = ready.send(Ok(()));
                        handler
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                while let Ok(request) = inbox.recv() {
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        request
                            .context
                            .dispatch(|| handler.handle(&request.method, request.params))
                    }));
                    match outcome {
                        Ok(answer) => {
                            let _ = request.reply.send(answer);
                        }
                        Err(panic) => {
                            let why = crate::system_runtime::panic_payload(panic.as_ref());
                            let _ = request.reply.send(Answer::Crashed(why));
                            break;
                        }
                    }
                }
                drop(handler);
            })
            .map_err(|error| {
                ComputerUseError::new(
                    error_code::ACCESSIBILITY_ERROR,
                    format!("could not start the Computer Use provider thread: {error}"),
                )
            })?;
        match readiness.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(Self { requests }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(ComputerUseError::new(
                error_code::ACTION_TIMEOUT,
                "timed out starting the Computer Use provider",
            )),
        }
    }

    fn enqueue(
        &self,
        method: &str,
        params: Value,
        expires_at: Instant,
    ) -> Result<mpsc::Receiver<Answer>, SessionFailure> {
        let input_generation =
            if super::acts_on_something(method) || params["restoreWindow"] == true {
                let (generation, stopped) = guard::arrival();
                if let Some(reason) = stopped {
                    return Err(SessionFailure::Provider(
                        guard::refusal(&reason).with_delivery(Some(NOT_DELIVERED)),
                    ));
                }
                Some(generation)
            } else {
                None
            };
        let (reply, answer) = mpsc::channel();
        self.requests
            .send(Request {
                method: method.to_string(),
                params,
                reply,
                context: RequestContext {
                    policy: input_policy::capture(),
                    scope: super::capture_request_scope(),
                    input_generation,
                    expires_at,
                },
            })
            .map_err(|_| {
                SessionFailure::Transport(ComputerUseError::new(
                    error_code::ACCESSIBILITY_ERROR,
                    "the Computer Use provider thread has ended",
                ))
            })?;
        Ok(answer)
    }

    /// One request, answered within `deadline` or not at all.
    pub(super) fn request(
        &self,
        method: &str,
        params: Value,
        deadline: Duration,
    ) -> Result<Value, SessionFailure> {
        let now = Instant::now();
        let expires_at = now.checked_add(deadline).unwrap_or(now);
        let answer = self.enqueue(method, params, expires_at)?;
        match answer.recv_timeout(expires_at.saturating_duration_since(Instant::now())) {
            Ok(Answer::Provider(Ok(value))) => Ok(value),
            Ok(Answer::Provider(Err(error))) => Err(SessionFailure::Provider(error)),
            Ok(Answer::Crashed(why)) => Err(SessionFailure::Transport(ComputerUseError::new(
                error_code::ACCESSIBILITY_ERROR,
                format!("the Computer Use provider crashed: {why}"),
            ))),
            Ok(Answer::TimedOut) | Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(SessionFailure::Transport(ComputerUseError::new(
                    error_code::ACTION_TIMEOUT,
                    format!(
                        "timed out after {}s waiting for the Computer Use provider to answer {method}",
                        deadline.as_secs()
                    ),
                )))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(SessionFailure::Transport(ComputerUseError::new(
                    error_code::ACCESSIBILITY_ERROR,
                    "the Computer Use provider ended without answering",
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer_use::{
        capture_request_scope, enter_request_scope, input_policy::InputPolicy,
    };
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct Fake {
        alive: Arc<AtomicBool>,
        answered: Arc<AtomicUsize>,
    }

    impl Handler for Fake {
        fn handle(&mut self, method: &str, params: Value) -> Result<Value, ComputerUseError> {
            self.answered.fetch_add(1, Ordering::SeqCst);
            match method {
                "echo" => Ok(params),
                "slow" => {
                    std::thread::sleep(Duration::from_millis(300));
                    Ok(json!("late"))
                }
                "refuse" => Err(ComputerUseError::new("app_not_found", "no such app")),
                "panic" => panic!("boom"),
                _ => Err(ComputerUseError::invalid_argument(format!(
                    "unknown {method}"
                ))),
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    fn stand() -> (ProviderThread, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let alive = Arc::new(AtomicBool::new(true));
        let answered = Arc::new(AtomicUsize::new(0));
        let (alive_in, answered_in) = (alive.clone(), answered.clone());
        let thread = ProviderThread::spawn("computer-use-fake", move || {
            Ok(Fake {
                alive: alive_in,
                answered: answered_in,
            })
        })
        .expect("spawn");
        (thread, alive, answered)
    }

    const WAIT: Duration = Duration::from_secs(5);

    struct BusyApp {
        reading: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
        calls: Vec<String>,
    }

    impl Handler for BusyApp {
        fn handle(&mut self, method: &str, _: Value) -> Result<Value, ComputerUseError> {
            self.calls.push(method.to_owned());
            if self.calls.len() == 1 {
                self.reading.send(()).unwrap();
                self.resume.recv_timeout(WAIT).expect("finish app read");
            }
            Ok(json!({
                "calls": self.calls,
                "policy": input_policy::current(),
                "scoped": capture_request_scope().is_some(),
            }))
        }
    }

    fn one_hand() -> std::sync::MutexGuard<'static, ()> {
        let held = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        held
    }

    fn queue(thread: &ProviderThread, method: &str, params: Value) -> mpsc::Receiver<Answer> {
        thread
            .enqueue(method, params, Instant::now() + WAIT)
            .expect("enqueue")
    }

    /// The real provider thread is inside its first app read until the caller
    /// has enqueued every request and changed the state under test.
    fn behind_read<T>(waiting: impl FnOnce(&ProviderThread) -> T) -> (ProviderThread, T) {
        let (reading, started) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let thread = ProviderThread::spawn("computer-use-busy-app", move || {
            Ok(BusyApp {
                reading,
                resume,
                calls: Vec::new(),
            })
        })
        .expect("spawn");
        let read = queue(&thread, "getAppState", json!({}));
        started.recv_timeout(WAIT).expect("app read began");
        let queued = waiting(&thread);
        release.send(()).unwrap();
        assert!(matches!(
            read.recv_timeout(WAIT),
            Ok(Answer::Provider(Ok(_)))
        ));
        (thread, queued)
    }

    fn refused(answer: mpsc::Receiver<Answer>, code: &str) {
        let Answer::Provider(Err(error)) = answer.recv_timeout(WAIT).expect("answer") else {
            panic!("expected a provider refusal");
        };
        assert_eq!(error.code, code);
        assert_eq!(error.delivery.as_deref(), Some(NOT_DELIVERED));
    }

    #[test]
    fn stop_then_resume_cancels_queued_input_and_restoration_but_not_reads() {
        let _hand = one_hand();
        let (thread, (pending, passive)) = behind_read(|thread| {
            let background = queue(thread, "pressKey", json!({"background": true}));
            let _shared = input_policy::enter(InputPolicy::SharedDesktop);
            let shared = queue(thread, "pressKey", json!({}));
            let restore = queue(thread, "getAppState", json!({"restoreWindow": true}));
            let passive = queue(thread, "listWindows", json!({}));
            guard::stop_with("test stop", || true);
            let stopped = thread.enqueue("pressKey", json!({}), Instant::now() + WAIT);
            guard::lift();
            assert!(
                matches!(stopped, Err(SessionFailure::Provider(error)) if error.code == error_code::STOPPED)
            );
            // This policy was already revoked before it entered the queue.
            let stale = queue(thread, "pressKey", json!({}));
            ([background, shared, restore, stale], passive)
        });
        for answer in pending {
            refused(answer, error_code::STOPPED);
        }
        assert!(matches!(
            passive.recv_timeout(WAIT),
            Ok(Answer::Provider(Ok(_)))
        ));
        let _fresh = input_policy::enter(InputPolicy::SharedDesktop);
        let next = thread
            .request("pressKey", json!({}), WAIT)
            .expect("fresh key");
        assert_eq!(
            next["calls"],
            json!(["getAppState", "listWindows", "pressKey"])
        );
        assert_eq!(next["policy"], json!(InputPolicy::SharedDesktop));
    }

    #[test]
    fn disconnected_expired_and_transport_timed_out_requests_never_enter_the_handler() {
        let _hand = one_hand();
        let (thread, pending) = behind_read(|thread| {
            let alive = Arc::new(AtomicBool::new(true));
            let caller = Arc::clone(&alive);
            let lost = {
                let _scope = enter_request_scope(Instant::now(), 5_000, move || {
                    caller.load(Ordering::Acquire)
                });
                queue(thread, "click", json!({}))
            };
            alive.store(false, Ordering::Release);
            let budget_ms = 10;
            let expired = {
                let _scope = enter_request_scope(Instant::now(), budget_ms, || true);
                queue(thread, "getAppState", json!({"restoreWindow": true}))
            };
            // This transport wait starts later and lasts at least as long
            // as the restore's budget. Both expire behind the same read.
            assert!(matches!(
                thread.request("pressKey", json!({}), Duration::from_millis(budget_ms)),
                Err(SessionFailure::Transport(error)) if error.code == error_code::ACTION_TIMEOUT
            ));
            [lost, expired]
        });
        for answer in pending {
            refused(answer, error_code::ACTION_TIMEOUT);
        }
        let next = thread.request("status", json!({}), WAIT).expect("status");
        assert_eq!(next["calls"], json!(["getAppState", "status"]));
        assert_eq!(next["scoped"], false);
    }

    #[test]
    fn the_provider_enters_and_restores_the_callers_scopes_for_each_request() {
        let _hand = one_hand();
        let (thread, ()) = behind_read(|_| ());
        {
            let _policy = input_policy::enter(InputPolicy::SharedDesktop);
            let _scope = enter_request_scope(Instant::now(), 5_000, || true);
            let key = thread.request("pressKey", json!({}), WAIT).expect("key");
            assert_eq!(key["policy"], json!(InputPolicy::SharedDesktop));
            assert_eq!(key["scoped"], true);
            guard::stop_with("test stop", || true);
            let _ended = enter_request_scope(Instant::now(), 0, || false);
            for method in [
                "getAppState",
                "status",
                "resume",
                "reflexReceipts",
                "reflexAck",
                "reflexStop",
            ] {
                thread
                    .request(method, json!({}), WAIT)
                    .expect("passive or control request");
            }
            guard::lift();
        }
        let next = thread
            .request("getAppState", json!({}), WAIT)
            .expect("next read");
        assert_eq!(next["policy"], json!(InputPolicy::Background));
        assert_eq!(next["scoped"], false);
    }

    fn wait_until(check: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(std::time::Instant::now() < deadline, "condition never held");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn answers_are_the_handlers_and_refusals_keep_the_session() {
        let (thread, _, answered) = stand();
        let echoed = thread
            .request("echo", json!({ "a": 1 }), Duration::from_secs(5))
            .expect("echo");
        assert_eq!(echoed, json!({ "a": 1 }));
        match thread.request("refuse", json!({}), Duration::from_secs(5)) {
            Err(SessionFailure::Provider(error)) => assert_eq!(error.code, "app_not_found"),
            other => panic!("expected a provider refusal, got {other:?}"),
        }
        assert_eq!(answered.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_deadline_is_a_transport_failure_that_names_the_method() {
        let (thread, _, _) = stand();
        match thread.request("slow", json!({}), Duration::from_millis(50)) {
            Err(SessionFailure::Transport(error)) => {
                assert_eq!(error.code, "action_timeout");
                assert!(error.message.contains("slow"), "{}", error.message);
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn a_crash_is_a_transport_failure_and_the_thread_ends() {
        let (thread, alive, _) = stand();
        match thread.request("panic", json!({}), Duration::from_secs(5)) {
            Err(SessionFailure::Transport(error)) => {
                assert!(error.message.contains("crashed: boom"), "{}", error.message);
            }
            other => panic!("expected a crash report, got {other:?}"),
        }
        wait_until(|| !alive.load(Ordering::SeqCst));
        assert!(matches!(
            thread.request("echo", json!(1), Duration::from_secs(1)),
            Err(SessionFailure::Transport(_))
        ));
    }

    #[test]
    fn dropping_the_session_drops_the_handler_on_its_own_thread() {
        let (thread, alive, _) = stand();
        assert!(alive.load(Ordering::SeqCst));
        drop(thread);
        wait_until(|| !alive.load(Ordering::SeqCst));
    }

    #[test]
    fn a_handler_that_cannot_start_is_the_sessions_error() {
        let failed = ProviderThread::spawn("computer-use-fake", || {
            Err::<Fake, _>(ComputerUseError::new("accessibility_error", "no COM today"))
        });
        assert_eq!(
            failed.err().map(|error| error.message).as_deref(),
            Some("no COM today")
        );
    }
}
