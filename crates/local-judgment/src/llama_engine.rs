#[cfg(any(target_os = "macos", test))]
use std::fs::{self, File};
#[cfg(any(target_os = "macos", test))]
use std::io::Read;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Mutex, mpsc};
#[cfg(target_os = "macos")]
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant;

#[cfg(target_os = "macos")]
use judgment_provider::TokenLimits;
#[cfg(any(target_os = "macos", test))]
use serde_json::Value;
#[cfg(target_os = "macos")]
use serde_json::json;
#[cfg(any(target_os = "macos", test))]
use sha2::{Digest, Sha256};

use crate::catalog::Model;
#[cfg(target_os = "macos")]
use crate::catalog::RuntimeProfile;
use crate::engine::Engine;
#[cfg(target_os = "macos")]
use crate::engine::{MAX_FRAME, Started, lock};
use crate::{Error, Result};

#[cfg(any(target_os = "macos", test))]
pub(crate) const CTX_SIZE: usize = 4096;
#[cfg(any(target_os = "macos", test))]
pub(crate) const MAX_PREDICT: i64 = 1024;
#[cfg(any(target_os = "macos", test))]
pub(crate) const TOKEN_HEADROOM: usize = 64;
#[cfg(target_os = "macos")]
pub(crate) const MAX_BUDGET: Duration = Duration::from_secs(30);
#[cfg(target_os = "macos")]
pub(crate) const VERIFY_OUTPUT_LIMIT: usize = 65_536;
#[cfg(target_os = "macos")]
pub(crate) const LLAMA_MAX_LEN: u64 = 3008;
#[cfg(any(target_os = "macos", test))]
pub(crate) const SANDBOX_POLICY: &str = "(version 1)(allow default)(deny network-outbound)";

#[cfg(target_os = "macos")]
const NATIVE_PROTOCOL_FAILED: &[u8] = br#"{"error":"native_protocol_failed"}"#;
#[cfg(target_os = "macos")]
const START_POLL_INTERVAL: Duration = Duration::from_millis(20);
#[cfg(target_os = "macos")]
const START_READY_DEADLINE: Duration = Duration::from_secs(110);
#[cfg(target_os = "macos")]
const START_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeMode {
    Verify,
    Model,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn native_arguments(
    executable: &Path,
    mode: NativeMode,
    model_file: Option<&Path>,
    model_id: Option<&str>,
    port: u16,
    capability: &str,
) -> Result<Vec<String>> {
    if !executable.is_absolute()
        || executable.file_name().and_then(|name| name.to_str()) != Some("llama-server")
    {
        return Err(Error::RuntimeFailed);
    }
    let exe_str = executable.to_str().ok_or(Error::RuntimeFailed)?.to_owned();
    if mode == NativeMode::Verify {
        return Ok(vec![exe_str, "--version".to_owned()]);
    }
    if port == 0 {
        return Err(Error::RuntimeFailed);
    }
    let model_file = model_file
        .filter(|path| path.is_absolute())
        .and_then(|path| path.to_str())
        .ok_or(Error::RuntimeFailed)?
        .to_owned();
    let model_id = model_id
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 96
                && id.as_bytes()[0].is_ascii_alphanumeric()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
        .ok_or(Error::RuntimeFailed)?
        .to_owned();
    Ok(vec![
        exe_str,
        "--model".to_owned(),
        model_file,
        "--alias".to_owned(),
        model_id,
        "--host".to_owned(),
        "127.0.0.1".to_owned(),
        "--port".to_owned(),
        port.to_string(),
        "--api-key".to_owned(),
        capability.to_owned(),
        "--threads".to_owned(),
        "2".to_owned(),
        "--threads-batch".to_owned(),
        "2".to_owned(),
        "--parallel".to_owned(),
        "1".to_owned(),
        "--ctx-size".to_owned(),
        CTX_SIZE.to_string(),
        "--n-predict".to_owned(),
        MAX_PREDICT.to_string(),
        "--n-gpu-layers".to_owned(),
        "0".to_owned(),
        "--no-jinja".to_owned(),
        "--offline".to_owned(),
        "--no-webui".to_owned(),
        "--no-context-shift".to_owned(),
        "--log-disable".to_owned(),
    ])
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn verify_native_model(
    directory: &Path,
    model: &Model,
    expected_path: &Path,
) -> Result<()> {
    if model.files.len() != 1 {
        return Err(Error::ModelFormatUnsupported);
    }
    let artifact = &model.files[0];
    let relative = crate::catalog::relative(&artifact.path)?;
    if !artifact.path.to_ascii_lowercase().ends_with(".gguf") {
        return Err(Error::ModelFormatUnsupported);
    }
    let root = fs::canonicalize(directory).map_err(|_| Error::Storage)?;
    let path = root.join(relative);
    let before = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
    if before.file_type().is_symlink() || !before.is_file() {
        return Err(Error::UnsafePath);
    }
    let canonical_path = fs::canonicalize(&path).map_err(|_| Error::Storage)?;
    let canonical_expected = fs::canonicalize(expected_path).map_err(|_| Error::Storage)?;
    if canonical_path != canonical_expected {
        return Err(Error::UnsafePath);
    }
    if before.len() != artifact.bytes {
        return Err(Error::Integrity);
    }
    let before_mtime = before.modified().map_err(|_| Error::Integrity)?;
    let mut file = File::open(&path).map_err(|_| Error::Storage)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|_| Error::Storage)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    if format!("{:x}", digest.finalize()) != artifact.sha256.to_ascii_lowercase() {
        return Err(Error::Integrity);
    }
    let after = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
    let after_mtime = after.modified().map_err(|_| Error::Integrity)?;
    if after.file_type().is_symlink()
        || !after.is_file()
        || after.len() != before.len()
        || after_mtime != before_mtime
    {
        return Err(Error::Integrity);
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn validate_native_request(model_id: &str, request: &Value) -> Result<i64> {
    let obj = request.as_object().ok_or(Error::Protocol)?;
    if obj.len() != 6 {
        return Err(Error::Protocol);
    }
    if obj.get("model").and_then(Value::as_str) != Some(model_id) {
        return Err(Error::Protocol);
    }
    if !obj.contains_key("messages") {
        return Err(Error::Protocol);
    }
    if obj.get("stream") != Some(&Value::Bool(false)) {
        return Err(Error::Protocol);
    }
    let temp_ok = matches!(
        obj.get("temperature"),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0)
    );
    if !temp_ok {
        return Err(Error::Protocol);
    }
    let max_tokens = obj
        .get("max_tokens")
        .and_then(Value::as_i64)
        .filter(|&tokens| (1..=MAX_PREDICT).contains(&tokens))
        .ok_or(Error::Protocol)?;
    let response_format = obj.get("response_format").and_then(Value::as_object);
    if response_format
        .and_then(|map| map.get("type"))
        .and_then(Value::as_str)
        != Some("json_schema")
    {
        return Err(Error::Protocol);
    }
    Ok(max_tokens)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn token_budget_exceeded(token_count: usize, max_tokens: i64) -> bool {
    (token_count as i128) + i128::from(max_tokens) + (TOKEN_HEADROOM as i128) > (CTX_SIZE as i128)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn check_models_list_identity(models: &Value, native_alias: &str) -> Result<()> {
    let data = models
        .as_object()
        .and_then(|map| map.get("data"))
        .and_then(Value::as_array)
        .ok_or(Error::Protocol)?;
    if data.iter().any(|item| {
        item.as_object()
            .and_then(|map| map.get("id"))
            .and_then(Value::as_str)
            == Some(native_alias)
    }) {
        Ok(())
    } else {
        Err(Error::Protocol)
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn rewrite_completion_identity(
    answer: &mut Value,
    native_alias: &str,
    model_id: &str,
) -> Result<()> {
    let obj = answer.as_object_mut().ok_or(Error::Protocol)?;
    if obj.get("model").and_then(Value::as_str) != Some(native_alias) {
        return Err(Error::Protocol);
    }
    obj.insert("model".to_owned(), Value::String(model_id.to_owned()));
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn sandbox_command(args: &[String]) -> Vec<String> {
    let mut cmd = Vec::with_capacity(args.len() + 3);
    cmd.push("/usr/bin/sandbox-exec".to_owned());
    cmd.push("-p".to_owned());
    cmd.push(SANDBOX_POLICY.to_owned());
    cmd.extend(args.iter().cloned());
    cmd
}

#[cfg(target_os = "macos")]
struct VerifyState {
    done: mpsc::Receiver<()>,
    total_bytes: Arc<AtomicUsize>,
}

#[cfg(target_os = "macos")]
struct ReactorConfig {
    model_id: String,
    native_alias: String,
    capability: String,
    base_url: String,
}

#[cfg(target_os = "macos")]
enum ReactorJob {
    Probe {
        timeout: Duration,
        reply: mpsc::SyncSender<Result<()>>,
    },
    Predict {
        request: Value,
        budget_ms: Option<u64>,
        reply: mpsc::SyncSender<Result<Vec<u8>>>,
    },
}

#[cfg(target_os = "macos")]
struct Reactor {
    tx: Mutex<Option<mpsc::SyncSender<ReactorJob>>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[cfg(target_os = "macos")]
impl Reactor {
    fn start(config: ReactorConfig) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<ReactorJob>(8);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<()>>(1);
        let handle = std::thread::Builder::new()
            .name("local-judgment-llama-reactor".to_owned())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = init_tx.send(Err(Error::RuntimeFailed));
                    return;
                };
                let Ok(client) = reqwest::Client::builder()
                    .no_proxy()
                    .pool_max_idle_per_host(2)
                    .pool_idle_timeout(Duration::from_secs(30))
                    .connect_timeout(Duration::from_secs(5))
                    .build()
                else {
                    let _ = init_tx.send(Err(Error::RuntimeFailed));
                    return;
                };
                let _ = init_tx.send(Ok(()));

                while let Ok(job) = rx.recv() {
                    match job {
                        ReactorJob::Probe { timeout, reply } => {
                            let result = rt.block_on(probe_async(&client, &config, timeout));
                            let _ = reply.send(result);
                        }
                        ReactorJob::Predict {
                            request,
                            budget_ms,
                            reply,
                        } => {
                            let result =
                                rt.block_on(predict_async(&client, &config, request, budget_ms));
                            let _ = reply.send(result);
                        }
                    }
                }
            })
            .map_err(|_| Error::RuntimeFailed)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx: Mutex::new(Some(tx)),
                handle: Mutex::new(Some(handle)),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(Error::RuntimeFailed)
            }
        }
    }

    fn probe(&self, timeout: Duration) -> Result<()> {
        let tx = lock(&self.tx).clone().ok_or(Error::RuntimeFailed)?;
        let (reply, rx) = mpsc::sync_channel(1);
        tx.send(ReactorJob::Probe { timeout, reply })
            .map_err(|_| Error::RuntimeFailed)?;
        rx.recv().map_err(|_| Error::RuntimeFailed)?
    }

    fn predict(&self, request: Value, budget_ms: Option<u64>) -> Result<Result<Vec<u8>>> {
        let tx = lock(&self.tx).clone().ok_or(Error::RuntimeFailed)?;
        let (reply, rx) = mpsc::sync_channel(1);
        tx.send(ReactorJob::Predict {
            request,
            budget_ms,
            reply,
        })
        .map_err(|_| Error::RuntimeFailed)?;
        rx.recv().map_err(|_| Error::RuntimeFailed)
    }
}

#[cfg(target_os = "macos")]
impl Drop for Reactor {
    fn drop(&mut self) {
        *lock(&self.tx) = None;
        if let Some(handle) = lock(&self.handle).take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) struct LlamaBackend {
    mode: LlamaMode,
}

#[cfg(target_os = "macos")]
enum LlamaMode {
    Verify {
        state: Mutex<Option<VerifyState>>,
    },
    Model {
        reactor: Reactor,
        ready_done: AtomicBool,
        watchdog: Mutex<Option<Child>>,
    },
}

#[cfg(target_os = "macos")]
impl LlamaBackend {
    pub(crate) fn disarm_watchdog(&self) {
        if let LlamaMode::Model { watchdog, .. } = &self.mode
            && let Some(mut child) = lock(watchdog).take()
        {
            if let Ok(pid) = i32::try_from(child.id()) {
                // SAFETY: `child` is an unwaited child owned by this Mutex and
                // spawned in its own process group (`process_group(0)`).
                unsafe {
                    if libc::getpgid(pid) == pid {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub(crate) fn ready(&self, engine: &Engine) -> Result<()> {
        match &self.mode {
            LlamaMode::Verify { state } => {
                let state = lock(state).take().ok_or(Error::RuntimeFailed)?;
                let deadline = Instant::now() + MAX_BUDGET;
                for _ in 0..2 {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() || state.done.recv_timeout(remaining).is_err() {
                        engine.stop_failed();
                        return Err(Error::RuntimeFailed);
                    }
                    if state.total_bytes.load(Ordering::Acquire) > VERIFY_OUTPUT_LIMIT {
                        engine.stop_failed();
                        return Err(Error::RuntimeFailed);
                    }
                }
                while Instant::now() < deadline {
                    if let Some(status) = engine.try_wait_status() {
                        return if status.success() {
                            Ok(())
                        } else {
                            Err(Error::RuntimeFailed)
                        };
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                engine.stop_failed();
                Err(Error::RuntimeFailed)
            }
            LlamaMode::Model {
                reactor,
                ready_done,
                ..
            } => {
                if ready_done.swap(true, Ordering::AcqRel) {
                    return Err(Error::RuntimeFailed);
                }
                let deadline = Instant::now() + START_READY_DEADLINE;
                loop {
                    if !engine.alive() {
                        return Err(Error::RuntimeFailed);
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        engine.stop_failed();
                        return Err(Error::RuntimeFailed);
                    }
                    let probe_timeout = remaining.min(START_PROBE_TIMEOUT);
                    if reactor.probe(probe_timeout).is_ok() {
                        if let Some(max_len) = std::num::NonZeroU64::new(LLAMA_MAX_LEN) {
                            engine.set_declared(TokenLimits {
                                max_len,
                                head_max_len: None,
                            });
                        }
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        engine.stop_failed();
                        return Err(Error::RuntimeFailed);
                    }
                    std::thread::sleep(START_POLL_INTERVAL);
                }
            }
        }
    }

    pub(crate) fn exchange(&self, bytes: &[u8], engine: &Engine) -> Result<Vec<u8>> {
        if bytes.len() >= MAX_FRAME {
            return Err(Error::TooLarge);
        }
        if !engine.alive() {
            return Err(Error::RuntimeFailed);
        }
        let LlamaMode::Model { reactor, .. } = &self.mode else {
            return Ok(NATIVE_PROTOCOL_FAILED.to_vec());
        };
        let Ok(envelope) = serde_json::from_slice::<Value>(bytes) else {
            return if engine.alive() {
                Ok(NATIVE_PROTOCOL_FAILED.to_vec())
            } else {
                Err(Error::RuntimeFailed)
            };
        };
        let (request, budget_ms) = match envelope.as_object() {
            Some(map)
                if map.len() == 2
                    && map.contains_key("request")
                    && map.contains_key("budget_ms") =>
            {
                let Some(req) = map.get("request") else {
                    return Ok(NATIVE_PROTOCOL_FAILED.to_vec());
                };
                let budget = match map.get("budget_ms") {
                    Some(Value::Null) | None => None,
                    Some(Value::Number(number)) => {
                        if let Some(ms) = number.as_u64() {
                            Some(ms)
                        } else if let Some(ms) =
                            number.as_f64().filter(|ms| ms.is_finite() && *ms >= 0.0)
                        {
                            Some(ms.min(u64::MAX as f64) as u64)
                        } else {
                            return Ok(NATIVE_PROTOCOL_FAILED.to_vec());
                        }
                    }
                    Some(_) => return Ok(NATIVE_PROTOCOL_FAILED.to_vec()),
                };
                (req, budget)
            }
            _ => (&envelope, None),
        };
        match reactor.predict(request.clone(), budget_ms) {
            Ok(Ok(out)) => Ok(out),
            Ok(Err(_)) => {
                if !engine.alive() {
                    Err(Error::RuntimeFailed)
                } else {
                    Ok(NATIVE_PROTOCOL_FAILED.to_vec())
                }
            }
            Err(_) => Err(Error::RuntimeFailed),
        }
    }
}

#[cfg(target_os = "macos")]
async fn probe_async(
    client: &reqwest::Client,
    config: &ReactorConfig,
    timeout: Duration,
) -> Result<()> {
    let _ = http_json(
        client,
        reqwest::Method::GET,
        &format!("{}/health", config.base_url),
        &config.capability,
        None,
        timeout,
    )
    .await?;
    let models = http_json(
        client,
        reqwest::Method::GET,
        &format!("{}/v1/models", config.base_url),
        &config.capability,
        None,
        timeout,
    )
    .await?;
    check_models_list_identity(&models, &config.native_alias)
}

#[cfg(target_os = "macos")]
async fn predict_async(
    client: &reqwest::Client,
    config: &ReactorConfig,
    mut request: Value,
    budget_ms: Option<u64>,
) -> Result<Vec<u8>> {
    if request.get("images").is_some() || request.get("videos").is_some() {
        return Err(Error::InputUnsupported);
    }
    let max_tokens = validate_native_request(&config.model_id, &request)?;
    let started = Instant::now();
    let budget = budget_ms.map_or(MAX_BUDGET, |ms| MAX_BUDGET.min(Duration::from_millis(ms)));
    let remaining = || -> Result<Duration> {
        let left = budget.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(Error::Timeout);
        }
        Ok(left)
    };

    let apply_body = json!({
        "messages": request["messages"],
        "add_generation_prompt": true,
    });
    let apply_timeout = remaining()?;
    let rendered = http_json(
        client,
        reqwest::Method::POST,
        &format!("{}/apply-template", config.base_url),
        &config.capability,
        Some(apply_body),
        apply_timeout,
    )
    .await?;
    let prompt = rendered
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or(Error::Protocol)?;

    let tokenize_body = json!({
        "content": prompt,
        "add_special": false,
        "parse_special": true,
    });
    let tokenize_timeout = remaining()?;
    let tokenized = http_json(
        client,
        reqwest::Method::POST,
        &format!("{}/tokenize", config.base_url),
        &config.capability,
        Some(tokenize_body),
        tokenize_timeout,
    )
    .await?;
    let tokens = tokenized
        .get("tokens")
        .and_then(Value::as_array)
        .ok_or(Error::Protocol)?;

    if token_budget_exceeded(tokens.len(), max_tokens) {
        let out = serde_json::to_vec(&json!({
            "model": config.model_id,
            "choices": [{
                "index": 0,
                "finish_reason": "length",
                "message": {"role": "assistant", "content": ""}
            }],
            "usage": {
                "prompt_tokens": tokens.len(),
                "completion_tokens": 0,
                "model_calls": 0,
                "processing_ms": started.elapsed().as_secs_f64() * 1000.0
            }
        }))
        .map_err(|_| Error::Protocol)?;
        if out.len() >= MAX_FRAME {
            return Err(Error::TooLarge);
        }
        return Ok(out);
    }

    request.as_object_mut().ok_or(Error::Protocol)?.insert(
        "model".to_owned(),
        Value::String(config.native_alias.clone()),
    );
    let completion_timeout = remaining()?;
    let mut answer = http_json(
        client,
        reqwest::Method::POST,
        &format!("{}/v1/chat/completions", config.base_url),
        &config.capability,
        Some(request),
        completion_timeout,
    )
    .await?;
    rewrite_completion_identity(&mut answer, &config.native_alias, &config.model_id)?;
    let usage = answer
        .as_object_mut()
        .and_then(|obj| obj.get_mut("usage"))
        .and_then(Value::as_object_mut)
        .ok_or(Error::Protocol)?;
    usage.insert(
        "processing_ms".to_owned(),
        json!(started.elapsed().as_secs_f64() * 1000.0),
    );
    let out = serde_json::to_vec(&answer).map_err(|_| Error::Protocol)?;
    if out.len() >= MAX_FRAME {
        return Err(Error::TooLarge);
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
async fn http_json(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    capability: &str,
    body: Option<Value>,
    timeout: Duration,
) -> Result<Value> {
    if timeout.is_zero() {
        return Err(Error::Timeout);
    }
    let work = async {
        let mut req = client.request(method, url).timeout(timeout).header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {capability}"),
        );
        if let Some(body) = body {
            let encoded = serde_json::to_vec(&body).map_err(|_| Error::Protocol)?;
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(encoded);
        }
        let mut response = req.send().await.map_err(|_| Error::RuntimeFailed)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Error::Protocol);
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_FRAME as u64)
        {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::RuntimeFailed)? {
            if bytes.len().saturating_add(chunk.len()) > MAX_FRAME {
                return Err(Error::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| Error::Timeout)?
}

#[cfg(target_os = "macos")]
pub(crate) fn spawn(
    runtime: &Path,
    profile: &RuntimeProfile,
    fingerprint: &str,
    model: Option<(&Path, &Model)>,
) -> Result<Arc<Engine>> {
    let native = profile.native.as_ref().ok_or(Error::Manifest)?;
    let executable = native.verify(runtime, &AtomicBool::new(false))?;
    let cache = crate::storage::child(runtime, "cache")?;
    crate::storage::private_dir(&cache)?;
    let model = match model {
        Some((directory, model)) => {
            let (model_file, _, _) = crate::llama::model_info(directory, model)?;
            Some((directory, model, model_file))
        }
        None => None,
    };
    spawn_verified(
        executable,
        &cache,
        fingerprint,
        model,
        profile.max_rss_bytes,
    )
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn spawn(
    _runtime: &Path,
    _profile: &crate::catalog::RuntimeProfile,
    _fingerprint: &str,
    _model: Option<(&Path, &Model)>,
) -> Result<Arc<Engine>> {
    Err(Error::Unsupported)
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn spawn_fixture(
    executable: PathBuf,
    model: Option<(&Path, &Model)>,
    max_rss_bytes: Option<u64>,
) -> Result<Arc<Engine>> {
    let executable = if executable.is_absolute() {
        executable
    } else {
        std::path::absolute(&executable).map_err(|_| Error::RuntimeFailed)?
    };
    let parent = executable.parent().ok_or(Error::RuntimeFailed)?;
    let cache = crate::storage::child(parent, "cache")?;
    crate::storage::private_dir(&cache)?;
    let model = match model {
        Some((directory, model)) => {
            let (model_file, _, _) = crate::llama::model_info(directory, model)?;
            Some((directory, model, model_file))
        }
        None => None,
    };
    spawn_verified(executable, &cache, "fixture-runtime", model, max_rss_bytes)
}

#[cfg(target_os = "macos")]
fn apply_isolated_env(command: &mut Command, cache: &Path) {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", cache)
        .env("TMPDIR", cache)
        .env("TMP", cache)
        .env("TEMP", cache)
        .env("OMP_NUM_THREADS", "2")
        .env("MKL_NUM_THREADS", "2")
        .env("OPENBLAS_NUM_THREADS", "2")
        .env("VECLIB_MAXIMUM_THREADS", "2")
        .env("NUMEXPR_NUM_THREADS", "2")
        .env("DO_NOT_TRACK", "1");
}

#[cfg(target_os = "macos")]
fn spawn_parent_watchdog(pgid: u32) -> Result<Child> {
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        "IFS= read -r _ || true; kill -9 -\"$1\" 2>/dev/null || true",
        "_",
        &pgid.to_string(),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .env_clear()
    .env("PATH", "/usr/bin:/bin")
    .process_group(0);
    cmd.spawn().map_err(|_| Error::RuntimeFailed)
}

#[cfg(target_os = "macos")]
fn spawn_verified(
    executable: PathBuf,
    cache: &Path,
    fingerprint: &str,
    model: Option<(&Path, &Model, PathBuf)>,
    max_rss_bytes: Option<u64>,
) -> Result<Arc<Engine>> {
    use std::os::unix::process::CommandExt;

    let executable = if executable.is_absolute() {
        executable
    } else {
        std::path::absolute(&executable).map_err(|_| Error::RuntimeFailed)?
    };
    let cwd = executable
        .parent()
        .ok_or(Error::RuntimeFailed)?
        .to_path_buf();

    if let Some((directory, model, model_file)) = model {
        let model_file = if model_file.is_absolute() {
            model_file
        } else {
            std::path::absolute(&model_file).map_err(|_| Error::RuntimeFailed)?
        };
        verify_native_model(directory, model, &model_file)?;

        let alias_suffix = uuid::Uuid::new_v4().simple().to_string();
        let prefix_len = model.id.len().min(79);
        let native_alias = format!("{}-{}", &model.id[..prefix_len], &alias_suffix[..16]);
        let capability = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| Error::RuntimeFailed)?;
        let port = listener
            .local_addr()
            .map_err(|_| Error::RuntimeFailed)?
            .port();
        drop(listener);

        let args = native_arguments(
            &executable,
            NativeMode::Model,
            Some(&model_file),
            Some(&native_alias),
            port,
            &capability,
        )?;
        let reactor = Reactor::start(ReactorConfig {
            model_id: model.id.clone(),
            native_alias,
            capability,
            base_url: format!("http://127.0.0.1:{port}"),
        })?;

        let cmd = sandbox_command(&args);
        let mut command = Command::new(&cmd[0]);
        command
            .args(&cmd[1..])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
        apply_isolated_env(&mut command, cache);
        let mut process = command.spawn().map_err(|_| Error::RuntimeFailed)?;
        let watchdog = match spawn_parent_watchdog(process.id()) {
            Ok(watchdog) => watchdog,
            Err(err) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(err);
            }
        };
        let started = Some(Started::new(model.id.clone(), fingerprint.to_owned()));
        let backend = LlamaBackend {
            mode: LlamaMode::Model {
                reactor,
                ready_done: AtomicBool::new(false),
                watchdog: Mutex::new(Some(watchdog)),
            },
        };
        Engine::from_llama(process, started, true, max_rss_bytes, backend)
    } else {
        let args = native_arguments(&executable, NativeMode::Verify, None, None, 0, "")?;
        let cmd = sandbox_command(&args);
        let mut command = Command::new(&cmd[0]);
        command
            .args(&cmd[1..])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        apply_isolated_env(&mut command, cache);
        let mut process = command.spawn().map_err(|_| Error::RuntimeFailed)?;
        let Some(mut stdout) = process.stdout.take() else {
            let _ = process.kill();
            let _ = process.wait();
            return Err(Error::RuntimeFailed);
        };
        let Some(mut stderr) = process.stderr.take() else {
            let _ = process.kill();
            let _ = process.wait();
            return Err(Error::RuntimeFailed);
        };
        let total_bytes = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = mpsc::sync_channel(2);
        let out_bytes = total_bytes.clone();
        let out_tx = done_tx.clone();
        if std::thread::Builder::new()
            .name("local-judgment-llama-verify-out".to_owned())
            .spawn(move || {
                drain_bounded(&mut stdout, &out_bytes);
                let _ = out_tx.send(());
            })
            .is_err()
        {
            let _ = process.kill();
            let _ = process.wait();
            return Err(Error::RuntimeFailed);
        }
        let err_bytes = total_bytes.clone();
        if std::thread::Builder::new()
            .name("local-judgment-llama-verify-err".to_owned())
            .spawn(move || {
                drain_bounded(&mut stderr, &err_bytes);
                let _ = done_tx.send(());
            })
            .is_err()
        {
            let _ = process.kill();
            let _ = process.wait();
            return Err(Error::RuntimeFailed);
        }

        let backend = LlamaBackend {
            mode: LlamaMode::Verify {
                state: Mutex::new(Some(VerifyState {
                    done: done_rx,
                    total_bytes,
                })),
            },
        };
        Engine::from_llama(process, None, true, None, backend)
    }
}

#[cfg(target_os = "macos")]
fn drain_bounded(reader: &mut impl Read, total: &AtomicUsize) {
    let mut buf = [0u8; 8 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                let prev = total.fetch_add(read, Ordering::AcqRel);
                if prev.saturating_add(read) > VERIFY_OUTPUT_LIMIT {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn child_resident_bytes(pid: i32) -> Option<u64> {
    // SAFETY: zero is a valid `rusage_info_v4` (integers and a byte array).
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a live `rusage_info_v4`, the size the V4 flavor
    // writes; the call reads nothing else of ours.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            std::ptr::from_mut(&mut info).cast(),
        )
    };
    (rc == 0).then_some(info.ri_resident_size)
}
