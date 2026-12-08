//! Prepare a fresh home and a single-endpoint, non-interactive Zo turn.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use url::{Host, Url};

const ENDPOINT_AUTH_ENV: &str = "ZEROCODE_ROUTER_ISOLATED_BOT";

/// The one custom provider a bot may use. An API key is never taken from the host.
pub struct BotZoEndpoint<'a> {
    pub name: &'a str,
    pub base_url: &'a str,
    pub model_id: &'a str,
    pub api_key: Option<&'a str>,
}

/// Paths and launch data produced together so the CLI uses the files we wrote.
/// The environment may contain a bot key, so this type does not implement `Debug`.
pub struct PreparedBotZo {
    home: PathBuf,
    cwd: PathBuf,
    settings: PathBuf,
    model: String,
    env: BTreeMap<&'static str, OsString>,
}

impl PreparedBotZo {
    /// The private home for this launch. The caller owns its lifetime.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The fresh directory Zo uses as its project, not the person's checkout.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The full replacement environment, not an overlay on the parent.
    pub fn environment(&self) -> impl Iterator<Item = (&'static str, &OsStr)> + '_ {
        self.env
            .iter()
            .map(|(&key, value)| (key, value.as_os_str()))
    }

    /// The exact arguments. Supply the turn prompt on stdin, never as arguments.
    #[must_use]
    pub fn argv(&self) -> Vec<&OsStr> {
        vec![
            OsStr::new("--plain"),
            OsStr::new("--json"),
            OsStr::new("--no-spawn"),
            OsStr::new("--settings"),
            self.settings.as_os_str(),
            OsStr::new("--cwd"),
            self.cwd.as_os_str(),
            OsStr::new("--model"),
            OsStr::new(&self.model),
            OsStr::new("--permission-mode"),
            OsStr::new("read-only"),
            OsStr::new("--allowed-tools"),
            // The CLI requires at least one name. This name is not registered.
            OsStr::new("mcp__bot_isolation__disabled"),
            OsStr::new("--prompt-file"),
            OsStr::new("-"),
        ]
    }
}

/// Build a launch for an absolute path to a trusted Zo executable.
/// The factory can set platform-specific launch flags. The builder clears
/// inherited and factory-set variables, then installs only the prepared
/// environment. Supply the prompt on the command's piped stdin.
///
/// This isolates configuration and provider selection. It is not an OS sandbox
/// for arbitrary executables or other processes running as the same user.
///
/// # Errors
///
/// Returns an error for a relative executable path.
pub fn build_isolated_zo_launch(
    zo_binary: &Path,
    prepared: &PreparedBotZo,
    command_in_env: impl FnOnce(&Path, &[(&str, &OsStr)]) -> Command,
) -> io::Result<Command> {
    if !zo_binary.is_absolute() {
        return Err(invalid("the Zo executable path must be absolute"));
    }
    let env: Vec<_> = prepared.environment().collect();
    let mut command = command_in_env(zo_binary, &env);
    command
        .env_clear()
        .envs(env)
        .args(prepared.argv())
        .current_dir(prepared.cwd())
        .stdin(Stdio::piped());
    Ok(command)
}

/// Create `bot_zo_home` as a **new** directory under an existing, trusted
/// parent. Never reuse an existing home, even an empty one. The caller must
/// keep this directory private and remove it when no longer needed. On Windows,
/// the new directories inherit the parent's access control.
///
/// # Errors
///
/// Returns an error for invalid endpoint input or if any private file or
/// directory cannot be created. On an I/O error after creation starts, a
/// partial directory may remain; do not launch from it.
pub fn prepare_isolated_bot_zo_env(
    bot_zo_home: &Path,
    endpoint: BotZoEndpoint<'_>,
) -> io::Result<PreparedBotZo> {
    let name = endpoint.name.trim();
    if name.is_empty()
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("invalid bot provider name"));
    }
    let model_id = endpoint.model_id.trim();
    if model_id.is_empty()
        || model_id.contains("://")
        || model_id.chars().any(char::is_whitespace)
        || model_id.chars().any(char::is_control)
    {
        return Err(invalid("invalid bot model ID"));
    }
    let (base_url, authority) = validate_base_url(endpoint.base_url)?;
    let key = endpoint.api_key.map(str::trim);
    if key.is_some_and(|key| key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic())) {
        return Err(invalid("invalid bot endpoint API key"));
    }
    if key.is_some()
        && base_url.scheme() == "http"
        && !keyed_http_host_is_local(&base_url, authority)
    {
        return Err(invalid(
            "bot endpoint API keys require HTTPS or HTTP with localhost or a local IP literal",
        ));
    }
    let model = format!("{name}/{model_id}");
    let settings = json!({
        "providers": [{
            "name": name,
            "base_url": base_url.as_str(),
            "models": [model_id],
            "requires_auth": key.is_some(),
            // The window's router prefix would require a key on a keyless public endpoint.
            "auth_env": key.map(|_| ENDPOINT_AUTH_ENV),
            // The bound OpenAI-compatible transport refuses HTTP redirects.
            "connection": { "id": "isolated-bot", "generation": 1 },
        }],
        "model": model,
        "helperModel": null,
        "advisorModel": null,
        "smart": {
            "enabled": false,
            "verifyCrossProvider": false,
            "allowCrossProviderDiversity": false,
            "feedbackInformedAuto": false,
            "plan": { "shadow": false },
            "autoClassifier": "off",
            "orchestration": "model",
            "classifierFallback": "off",
            "quotaFallback": false,
            "quotaWaitBandMinutes": 0,
        },
        "mcpServers": {},
        "disableAllHooks": true,
        "autoMemoryEnabled": false,
        "modelUpdatePolicy": "pinned",
    });

    let leaf = bot_zo_home
        .file_name()
        .filter(|_| bot_zo_home.is_absolute())
        .ok_or_else(|| invalid("bot home must name a new absolute directory"))?;
    let parent = bot_zo_home
        .parent()
        .ok_or_else(|| invalid("bot home needs a parent"))?;
    let home = parent.canonicalize()?.join(leaf);
    let zo = home.join(".zo");
    let cwd = home.join("work");
    let config = home.join(".config");
    let temp = home.join("tmp");
    let bin = home.join("bin");
    for dir in [&home, &zo, &cwd, &config, &temp, &bin] {
        create_private_dir(dir)?;
    }
    let settings_path = zo.join("settings.json");
    write_private_json(&settings_path, &settings)?;
    write_private_json(&zo.join("credentials.json"), &json!({}))?;
    let env = build_replacement_env_for_platform(&home, key, cfg!(windows), |name| {
        std::env::var_os(name)
    });
    Ok(PreparedBotZo {
        home,
        cwd,
        settings: settings_path,
        model,
        env,
    })
}

/// Build the replacement environment from a private home and an already
/// validated endpoint key. The host lookup is used only for Windows' system directory.
#[doc(hidden)] // Also exercised on non-Windows hosts by the portable proof.
pub fn build_replacement_env_for_platform(
    home: &Path,
    key: Option<&str>,
    windows: bool,
    host_var: impl Fn(&str) -> Option<OsString>,
) -> BTreeMap<&'static str, OsString> {
    let zo = home.join(".zo");
    let config = home.join(".config");
    let temp = home.join("tmp");
    let mut env = BTreeMap::from([
        ("HOME", home.as_os_str().to_owned()),
        ("XDG_CONFIG_HOME", config.clone().into_os_string()),
        ("ZO_CONFIG_HOME", zo.clone().into_os_string()),
        ("ZO_HOME", zo.into_os_string()),
        ("PATH", home.join("bin").into_os_string()),
        ("TMPDIR", temp.clone().into_os_string()),
        ("TEMP", temp.clone().into_os_string()),
        ("TMP", temp.into_os_string()),
        // env_clear strips the host's proxy, telemetry and window reporter settings.
        // Bypass proxies from OS settings too, even when reqwest has system-proxy support.
        ("NO_PROXY", "*".into()),
        ("ZO_DISABLE_KEYCHAIN", "1".into()),
        ("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1".into()),
        ("ZO_DISABLE_MODEL_DISCOVERY", "1".into()),
        ("ZO_DISABLE_ANCESTOR_DISCOVERY", "1".into()),
        ("ZO_DISABLE_NETWORK_WAIT", "1".into()),
    ]);
    if windows {
        let system_root = host_var("SystemRoot")
            .filter(|value| !value.is_empty())
            .or_else(|| host_var("WINDIR").filter(|value| !value.is_empty()))
            .unwrap_or_else(|| r"C:\Windows".into());
        env.insert("SystemRoot", system_root);
        env.insert("USERPROFILE", home.as_os_str().to_owned());
        env.insert("APPDATA", config.clone().into_os_string());
        env.insert("LOCALAPPDATA", config.into_os_string());
    }
    if let Some(key) = key {
        // Zo adopts this key at startup and binds it to this route, not to disk.
        env.insert(ENDPOINT_AUTH_ENV, key.into());
    }
    env
}

fn keyed_http_host_is_local(url: &Url, authority: &str) -> bool {
    fn local_ipv4(ip: Ipv4Addr) -> bool {
        // This excludes shared carrier space (100.64.0.0/10).
        ip.is_loopback() || ip.is_private() || ip.is_link_local()
    }

    match url.host() {
        Some(Host::Domain(_)) => {
            // Require the literal name, not a spelling rewritten by URL normalization.
            let name = authority.split(':').next().unwrap_or_default();
            name.strip_suffix('.')
                .unwrap_or(name)
                .eq_ignore_ascii_case("localhost")
        }
        Some(Host::Ipv4(ip)) => local_ipv4(ip),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unicast_link_local()
                || ip.is_unique_local()
                || ip.to_ipv4_mapped().is_some_and(local_ipv4)
        }
        None => false,
    }
}

fn validate_base_url(input: &str) -> io::Result<(Url, &str)> {
    let error = || {
        invalid(
            "bot base URL must be HTTP(S) with an explicit host and no credentials, query, or fragment",
        )
    };
    let input = input.trim();
    let (scheme, tail) = input.split_once("://").ok_or_else(error)?;
    let authority = tail.split(['/', '?', '#']).next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || authority.is_empty()
        || authority.contains('@')
        || input.contains('\\')
        || input
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(error());
    }
    let parsed = Url::parse(input).map_err(|_| error())?;
    if !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(error());
    }
    Ok((parsed, authority))
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(path)
}

fn write_private_json(path: &Path, value: &Value) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(value.to_string().as_bytes())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
