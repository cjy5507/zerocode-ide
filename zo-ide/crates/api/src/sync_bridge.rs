//! Shared sync-context concurrency policy: the single sync↔async bridge
//! ([`run_blocking`]) and the workspace Mutex-poison recovery helper
//! ([`lock_recovered`]).
//!
//! Historically five hand-rolled copies of this bridge lived across the
//! workspace (api client token refresh, CLI auth / runtime-support / MCP /
//! LSP runtimes), each re-implementing the runtime-flavor check with a
//! subtly different fallback. The flavor check is load-bearing:
//! `tokio::task::block_in_place` panics on a `current_thread` runtime
//! (tokio docs: "This function panics if called from a `current_thread`
//! runtime"), so any copy that skips or botches the branch is a latent
//! panic path. This module is the one implementation; the former copies
//! delegate here.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::runtime::{Handle, RuntimeFlavor};

static FALLBACK: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Acquire `mutex`, recovering the guard when a previous holder panicked.
///
/// Workspace poison policy — decided per protected *type*, not per call
/// site, and recorded as a comment where the type is declared:
/// - Recover with this helper when the protected data's invariants hold at
///   every possible panic point under the lock (single-field replaces,
///   append-only pushes, full-value map inserts). For such types the poison
///   flag carries no usable information: the data is exactly as consistent
///   as before the panicking holder acquired the lock, while propagating
///   the panic would brick every later user of the value.
/// - Keep `.lock().expect("<why unrecoverable>")` when a writer can panic
///   between dependent mutations, leaving half-updated state that later
///   readers must not observe.
pub fn lock_recovered<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lazily-built private runtime backing [`run_blocking`] whenever the
/// ambient runtime (if any) cannot be re-entered.
///
/// Keep the IO/time drivers running between calls too. The shared HTTP pool
/// can hand a later async caller a connection opened by a synchronous call;
/// parking that connection's driver when `block_on` returns strands it.
/// The minimum worker count keeps that driver alive without sizing a pool
/// for work already driven by the caller of `block_on`.
fn fallback_runtime() -> &'static tokio::runtime::Runtime {
    FALLBACK.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::num::NonZeroUsize::MIN.get())
            .enable_all()
            .build()
            .expect("sync_bridge fallback runtime: the IO worker must be available")
    })
}

/// Default HTTP policy for discovery and OAuth. Call *inside* the future
/// driven by `run_blocking`, and set the total timeout on each request.
/// Only our own runtime is known to outlive every pooled connection. An
/// ambient runtime can disappear as soon as its caller returns, even when
/// it has multiple workers. Never initialize the fallback just to check it.
pub fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let (Some(runtime), Ok(current)) = (FALLBACK.get(), Handle::try_current()) {
        if runtime.handle().id() == current.id() {
            if let Some(client) = CLIENT.get() {
                return Ok(client.clone());
            }
            let client = reqwest::Client::builder().build()?;
            return Ok(CLIENT.get_or_init(|| client).clone());
        }
    }
    reqwest::Client::builder().build()
}

/// Drive `fut` to completion from a synchronous context, whether or not a
/// tokio runtime is already active on this thread.
///
/// Branches (tokio 1.x documented semantics):
/// - **Ambient multi-thread runtime** — `block_in_place` hands other tasks
///   off this worker before blocking, then `Handle::block_on` re-enters the
///   async context; this is the exact bridge pattern the `Handle::block_on`
///   and `block_in_place` docs prescribe.
/// - **Ambient `current_thread` runtime** — `block_in_place` would panic
///   there, and `Handle::block_on` from a helper thread only makes progress
///   while the runtime's owner thread happens to be parked in `block_on`
///   (nothing else drives its IO/time drivers). The private fallback
///   runtime owns its drivers, so the future progresses unconditionally.
/// - **No ambient runtime** — plain sync entry point: fallback runtime.
///
/// Like every blocking bridge, this must not be called from *async* code on
/// a `current_thread` runtime — the only driver thread would block itself,
/// and tokio aborts with "Cannot start a runtime from within a runtime"
/// (the per-copy implementations this replaces failed the same way).
pub fn run_blocking<F: Future>(fut: F) -> F::Output {
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(fut))
        }
        _ => fallback_runtime().block_on(fut),
    }
}

/// Start `fut` on a runtime that keeps driving it after the synchronous
/// caller moves on, and hand back its handle.
///
/// The ambient runtime when it is multi-thread, else the private fallback
/// runtime — for [`run_blocking`]'s reason: a `current_thread` runtime's
/// tasks progress only while its owner thread is parked in `block_on`, so a
/// task spawned there and then waited on through [`run_blocking`] would
/// never run.
pub fn spawn_detached<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => handle.spawn(fut),
        _ => fallback_runtime().spawn(fut),
    }
}

#[cfg(test)]
mod tests {
    use super::{run_blocking, spawn_detached};

    /// Exercises the fallback runtime's time driver: if `fallback_runtime`
    /// ever loses `enable_all`, this sleep panics with "no reactor running".
    const DRIVER_PROBE_SLEEP: std::time::Duration = std::time::Duration::from_millis(1);

    async fn probe() -> u32 {
        tokio::time::sleep(DRIVER_PROBE_SLEEP).await;
        42
    }

    #[test]
    fn no_ambient_runtime_uses_fallback() {
        assert_eq!(run_blocking(probe()), 42);
    }

    #[test]
    fn bridge_http_reuses_one_socket_for_redirects_and_isolates_other_runtimes() {
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let listener = run_blocking(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let url = format!("http://{}/start", listener.local_addr().unwrap());
        let server = spawn_detached(async move {
            loop {
                let (stream, addr) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).await.unwrap_or_default() > 0 {
                        let redirect = line.starts_with("GET /start ");
                        loop {
                            line.clear();
                            if reader.read_line(&mut line).await.unwrap_or_default() == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                break;
                            }
                        }
                        let body = addr.to_string();
                        let response = if redirect {
                            "HTTP/1.1 302 Found\r\nLocation: /end\r\nContent-Length: 0\r\n\r\n".to_owned()
                        } else {
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                        };
                        reader.get_mut().write_all(response.as_bytes()).await.unwrap();
                        line.clear();
                    }
                });
            }
        });
        let url = url.as_str();
        let get = |seconds| async move {
            let timeout = Duration::from_secs(seconds);
            let request = super::http_client().unwrap().get(url).timeout(timeout);
            assert_eq!(request.try_clone().unwrap().build().unwrap().timeout(), Some(&timeout));
            let response = request.send().await.unwrap();
            assert_eq!(response.url().path(), "/end");
            response.text().await.unwrap()
        };
        let first = run_blocking(get(6));
        assert_eq!(first, run_blocking(get(10)));
        let other = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        assert_ne!(first, other.block_on(get(30)));
        server.abort();
    }

    #[test]
    fn a_pooled_connection_keeps_progressing_after_the_sync_call_returns() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").expect("a local endpoint");
        let url = format!("http://{}", listener.local_addr().expect("endpoint address"));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the pooled connection");
            stream.set_read_timeout(Some(Duration::from_secs(5))).expect("bounded server");
            let mut reader = BufReader::new(stream.try_clone().expect("read the connection"));
            for _ in 0..2 {
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or_default() == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok")
                    .expect("answer without closing the connection");
            }
        });
        let client = crate::providers::shared_http_client();
        let get = || async { client.get(&url).send().await.expect("a response").text().await.expect("the body") };
        assert_eq!(run_blocking(get()), "ok");

        let other = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("another runtime");
        let second = other.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), get()).await
        });
        assert_eq!(second.expect("the first call's idle driver must not hold the next call"), "ok");
        server.join().expect("the endpoint finished both requests");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_thread_ambient_reenters_via_block_in_place() {
        assert_eq!(run_blocking(probe()), 42);
    }

    #[test]
    fn lock_recovered_survives_a_poisoned_mutex() {
        let cell = std::sync::Mutex::new(7_u32);
        let poison = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _guard = cell.lock().expect("first acquire");
                    panic!("poison the lock on purpose");
                })
                .join()
        });
        assert!(poison.is_err(), "holder thread must have panicked");
        assert_eq!(*super::lock_recovered(&cell), 7);
    }

    #[tokio::test]
    async fn current_thread_ambient_routes_helper_threads_to_fallback() {
        // spawn_blocking threads inherit the runtime context, so the bridge
        // sees a CurrentThread handle and must take the fallback branch
        // (block_in_place would panic, Handle::block_on could stall).
        let out = tokio::task::spawn_blocking(|| run_blocking(probe()))
            .await
            .expect("spawn_blocking join");
        assert_eq!(out, 42);
    }

    /// A detached task runs on while its caller is parked in a bounded wait
    /// on another future, and its handle hands the value over afterwards —
    /// with no ambient runtime, and under a `current_thread` one whose owner
    /// thread is the one waiting.
    #[test]
    fn a_detached_task_finishes_after_its_callers_wait_ends() {
        use std::time::Duration;
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let mut task = spawn_detached(async move {
            let _ = released.await;
            probe().await
        });
        let early = run_blocking(async { tokio::time::timeout(Duration::from_millis(20), &mut task).await });
        assert!(early.is_err(), "the task is still waiting for its release");
        release.send(()).expect("the task holds the other end");
        assert_eq!(run_blocking(task).expect("the task ran to its end"), 42);

        let owner = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        let value = owner.block_on(async {
            let task = spawn_detached(probe());
            tokio::task::spawn_blocking(move || run_blocking(task)).await.expect("the helper thread")
        });
        assert_eq!(value.expect("the task ran on the fallback runtime"), 42);
    }
}
