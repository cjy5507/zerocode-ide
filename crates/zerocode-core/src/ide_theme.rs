//! Declarative custom IDE themes and strict CSS token/color validation.
//!
//! Built-in themes and user JSON theme files (`<config_root>/themes/*.json`)
//! share one unified [`IdeTheme`] schema and pass through the same
//! [`parse_theme_json`] validator.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Maximum byte size accepted for a single theme JSON document (64 KiB).
pub const MAX_THEME_JSON_BYTES: usize = 64 * 1024;
/// Maximum number of CSS custom property overrides in one theme.
pub const MAX_THEME_TOKENS: usize = 256;
/// Maximum number of user theme files loaded from `<config_root>/themes`.
pub const MAX_USER_THEMES: usize = 64;
/// Maximum length of a theme ID in bytes.
pub const MAX_THEME_ID_LEN: usize = 64;
/// Maximum length of a CSS custom property name in bytes.
pub const MAX_TOKEN_NAME_LEN: usize = 64;
/// Maximum length of a CSS color value in bytes.
pub const MAX_COLOR_VALUE_BYTES: usize = 96;
/// Maximum length of a theme display name in bytes.
pub const MAX_THEME_NAME_LEN: usize = 128;
/// Maximum length of a theme author string in bytes.
pub const MAX_THEME_AUTHOR_LEN: usize = 128;

const ALLOWED_COLOR_SPACES: &[&str] = &[
    "srgb",
    "srgb-linear",
    "display-p3",
    "a98-rgb",
    "prophoto-rgb",
    "rec2020",
    "xyz",
    "xyz-d50",
    "xyz-d65",
];

const BUILTIN_THEME_SPECS: &[&str] = &[
    include_str!("ide_themes/tokyo_night.json"),
    include_str!("ide_themes/catppuccin_mocha.json"),
    include_str!("ide_themes/solarized_light.json"),
];

/// Base brightness polarity of a declarative IDE theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeAppearance {
    Dark,
    Light,
}

/// Origin of a loaded IDE theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSource {
    Builtin,
    User,
}

/// Validated declarative IDE theme definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeTheme {
    pub id: String,
    pub name: String,
    pub appearance: ThemeAppearance,
    #[serde(default)]
    pub author: Option<String>,
    pub source: ThemeSource,
    pub tokens: BTreeMap<String, String>,
}

/// Merged result of loading built-in and user themes, keeping non-fatal
/// per-file failures as structured warnings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeLoadReport {
    pub themes: Vec<IdeTheme>,
    pub warnings: Vec<String>,
}

/// Validation and parsing failures for declarative IDE themes.
#[derive(Debug)]
pub enum ThemeError {
    Io(std::io::Error),
    NotRegularFile,
    InvalidUtf8,
    JsonTooLarge { size: usize, max: usize },
    InvalidJson(serde_json::Error),
    InvalidId(String),
    InvalidName(String),
    InvalidAuthor,
    TooManyTokens { count: usize, max: usize },
    InvalidTokenName(String),
    InvalidColorValue(String),
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "failed to read theme file: {err}"),
            Self::NotRegularFile => f.write_str("theme path is not a regular file"),
            Self::InvalidUtf8 => f.write_str("theme file is not valid UTF-8"),
            Self::JsonTooLarge { size, max } => {
                write!(
                    f,
                    "theme JSON exceeds maximum size of {max} bytes ({size} bytes)"
                )
            }
            Self::InvalidJson(err) => write!(f, "invalid theme JSON: {err}"),
            Self::InvalidId(id) => {
                write!(
                    f,
                    "invalid theme id {id:?}: expected 1..=64 lowercase ASCII [a-z0-9-]"
                )
            }
            Self::InvalidName(name) => {
                write!(
                    f,
                    "invalid theme name {name:?}: expected non-empty text within 128 bytes"
                )
            }
            Self::InvalidAuthor => {
                f.write_str("invalid theme author: expected printable text within 128 bytes")
            }
            Self::TooManyTokens { count, max } => {
                write!(
                    f,
                    "theme defines {count} tokens, exceeding maximum of {max}"
                )
            }
            Self::InvalidTokenName(name) => {
                write!(
                    f,
                    "invalid CSS token name {name:?}: expected 3..=64 chars matching --[a-z0-9-]+"
                )
            }
            Self::InvalidColorValue(color) => write!(f, "invalid CSS color value {color:?}"),
        }
    }
}

impl std::error::Error for ThemeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::InvalidJson(err) => Some(err),
            _ => None,
        }
    }
}

impl From<serde_json::Error> for ThemeError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidJson(err)
    }
}

#[derive(Deserialize)]
struct RawIdeTheme {
    id: String,
    name: String,
    appearance: ThemeAppearance,
    #[serde(default)]
    author: Option<String>,
    tokens: BTreeMap<String, String>,
}

/// Validate a theme identifier (`[a-z0-9-]`, 1..=64 bytes, no separators or `..`).
pub fn validate_theme_id(id: &str) -> Result<&str, ThemeError> {
    if (1..=MAX_THEME_ID_LEN).contains(&id.len())
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        Ok(id)
    } else {
        Err(ThemeError::InvalidId(id.to_string()))
    }
}

/// Validate a CSS custom property name (`--[a-z0-9-]+`, 3..=64 bytes).
pub fn validate_token_name(name: &str) -> Result<&str, ThemeError> {
    if (3..=MAX_TOKEN_NAME_LEN).contains(&name.len())
        && name.starts_with("--")
        && name[2..]
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        Ok(name)
    } else {
        Err(ThemeError::InvalidTokenName(name.to_string()))
    }
}

/// Validate a CSS color value against a strict injection-safe allowlist.
///
/// Accepts `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, and safe functional colors
/// (`rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`, `oklch(...)`, `oklab(...)`,
/// `color(<space> ...)`). Rejects control characters, non-ASCII characters,
/// values longer than 96 bytes, `url(`, `expression(`, `;`, `{`, `}`, `/*`, `\`,
/// `<`, `>`, and nested function calls.
pub fn validate_color_value(raw: &str) -> Result<Cow<'_, str>, ThemeError> {
    if raw.len() > MAX_COLOR_VALUE_BYTES
        || raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || !byte.is_ascii())
    {
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_forbidden_css_syntax(trimmed) {
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    }

    if let Some(hex) = trimmed.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(Cow::Borrowed(trimmed));
        }
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    }

    let Some(open) = trimmed.find('(') else {
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    };
    if !trimmed.ends_with(')') {
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    }

    let func = &trimmed[..open];
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    if inner.contains('(') || inner.contains(')') {
        return Err(ThemeError::InvalidColorValue(raw.to_string()));
    }

    let valid = if func.eq_ignore_ascii_case("rgb") || func.eq_ignore_ascii_case("rgba") {
        validate_triple_func(inner, true, false)
    } else if func.eq_ignore_ascii_case("hsl") || func.eq_ignore_ascii_case("hsla") {
        validate_triple_func(inner, true, true)
    } else if func.eq_ignore_ascii_case("oklch") {
        validate_oklch_args(inner)
    } else if func.eq_ignore_ascii_case("oklab") {
        validate_triple_func(inner, false, false)
    } else if func.eq_ignore_ascii_case("color") {
        validate_color_space_args(inner)
    } else {
        false
    };

    if valid {
        Ok(Cow::Borrowed(trimmed))
    } else {
        Err(ThemeError::InvalidColorValue(raw.to_string()))
    }
}

fn contains_forbidden_css_syntax(value: &str) -> bool {
    const FORBIDDEN_CHARS: &[char] = &[
        ';', '{', '}', '\\', '<', '>', '"', '\'', '`', ':', '!', '@', '$', '&', '*', '=', '?', '[',
        ']', '^', '_', '|', '~',
    ];
    if value.chars().any(|ch| FORBIDDEN_CHARS.contains(&ch)) {
        return true;
    }
    if value.contains("/*") || value.contains("*/") {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    lower.contains("url(") || lower.contains("expression(")
}

fn validate_triple_func(inner: &str, allow_comma: bool, first_is_angle: bool) -> bool {
    if inner.contains(',') {
        if !allow_comma || inner.contains('/') {
            return false;
        }
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 3 && parts.len() != 4 {
            return false;
        }
        let first_ok = if first_is_angle {
            is_number_or_angle(parts[0])
        } else {
            is_number_or_percent(parts[0])
        };
        let rest_ok = parts[1..].iter().all(|part| is_number_or_percent(part));
        return first_ok && rest_ok;
    }

    let Some((channels, alpha)) = split_optional_alpha(inner) else {
        return false;
    };
    let tokens: Vec<&str> = channels.split_ascii_whitespace().collect();
    if tokens.len() != 3 {
        return false;
    }
    let first_ok = if first_is_angle {
        is_number_or_angle(tokens[0])
    } else {
        is_number_or_percent(tokens[0])
    };
    let rest_ok = tokens[1..].iter().all(|part| is_number_or_percent(part));
    let alpha_ok = alpha.is_none_or(is_number_or_percent);
    first_ok && rest_ok && alpha_ok
}

fn validate_oklch_args(inner: &str) -> bool {
    if inner.contains(',') {
        return false;
    }
    let Some((channels, alpha)) = split_optional_alpha(inner) else {
        return false;
    };
    let tokens: Vec<&str> = channels.split_ascii_whitespace().collect();
    tokens.len() == 3
        && is_number_or_percent(tokens[0])
        && is_number_or_percent(tokens[1])
        && is_number_or_angle(tokens[2])
        && alpha.is_none_or(is_number_or_percent)
}

fn validate_color_space_args(inner: &str) -> bool {
    if inner.contains(',') {
        return false;
    }
    let Some((channels, alpha)) = split_optional_alpha(inner) else {
        return false;
    };
    let tokens: Vec<&str> = channels.split_ascii_whitespace().collect();
    if tokens.len() != 4 {
        return false;
    }
    let space_ok = ALLOWED_COLOR_SPACES
        .iter()
        .any(|allowed| tokens[0].eq_ignore_ascii_case(allowed));
    let coords_ok = tokens[1..].iter().all(|part| is_number_or_percent(part));
    space_ok && coords_ok && alpha.is_none_or(is_number_or_percent)
}

fn split_optional_alpha(inner: &str) -> Option<(&str, Option<&str>)> {
    let mut parts = inner.split('/');
    let channels = parts.next()?.trim();
    if channels.is_empty() {
        return None;
    }
    match (parts.next(), parts.next()) {
        (None, None) => Some((channels, None)),
        (Some(alpha), None) => {
            let alpha = alpha.trim();
            if alpha.is_empty() || alpha.split_ascii_whitespace().count() != 1 {
                None
            } else {
                Some((channels, Some(alpha)))
            }
        }
        _ => None,
    }
}

fn is_number_or_percent(token: &str) -> bool {
    let number = token.strip_suffix('%').unwrap_or(token);
    is_css_number(number)
}

fn is_number_or_angle(token: &str) -> bool {
    let number = ["deg", "rad", "grad", "turn"]
        .into_iter()
        .find_map(|unit| {
            (token.len() > unit.len()
                && token[token.len() - unit.len()..].eq_ignore_ascii_case(unit))
            .then(|| &token[..token.len() - unit.len()])
        })
        .unwrap_or(token);
    is_css_number(number)
}

fn is_css_number(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if digits.is_empty() {
        return false;
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    for byte in digits.bytes() {
        if byte.is_ascii_digit() {
            saw_digit = true;
        } else if byte == b'.' && !saw_dot {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit && raw.parse::<f64>().is_ok_and(f64::is_finite)
}

/// Parse and validate a declarative IDE theme JSON document.
pub fn parse_theme_json(raw: &str, source: ThemeSource) -> Result<IdeTheme, ThemeError> {
    if raw.len() > MAX_THEME_JSON_BYTES {
        return Err(ThemeError::JsonTooLarge {
            size: raw.len(),
            max: MAX_THEME_JSON_BYTES,
        });
    }

    let parsed: RawIdeTheme = serde_json::from_str(raw)?;
    validate_theme_id(&parsed.id)?;

    let name = parsed.name.trim();
    if name.is_empty()
        || name.len() > MAX_THEME_NAME_LEN
        || parsed.name.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(ThemeError::InvalidName(parsed.name));
    }

    let author = match parsed.author {
        Some(raw_author) => {
            if raw_author.bytes().any(|byte| byte.is_ascii_control()) {
                return Err(ThemeError::InvalidAuthor);
            }
            let trimmed = raw_author.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() > MAX_THEME_AUTHOR_LEN {
                return Err(ThemeError::InvalidAuthor);
            } else {
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    if parsed.tokens.len() > MAX_THEME_TOKENS {
        return Err(ThemeError::TooManyTokens {
            count: parsed.tokens.len(),
            max: MAX_THEME_TOKENS,
        });
    }

    let mut tokens = BTreeMap::new();
    for (token_name, color_value) in parsed.tokens {
        validate_token_name(&token_name)?;
        let validated_value = validate_color_value(&color_value)?;
        tokens.insert(token_name, validated_value.into_owned());
    }

    Ok(IdeTheme {
        id: parsed.id,
        name: name.to_string(),
        appearance: parsed.appearance,
        author,
        source,
        tokens,
    })
}

static BUILTIN_THEMES: OnceLock<Vec<IdeTheme>> = OnceLock::new();

/// Return the curated built-in IDE themes, parsed through [`parse_theme_json`].
#[must_use]
pub fn builtin_themes() -> Vec<IdeTheme> {
    BUILTIN_THEMES
        .get_or_init(|| {
            BUILTIN_THEME_SPECS
                .iter()
                .map(|spec| {
                    parse_theme_json(spec, ThemeSource::Builtin)
                        .expect("built-in IDE theme specs must satisfy the IdeTheme schema")
                })
                .collect()
        })
        .clone()
}

/// Load built-in themes merged with validated user JSON files in `user_dir`.
///
/// User files are scanned in sorted filename order up to [`MAX_USER_THEMES`].
/// A user theme whose `id` matches a built-in theme cleanly replaces it with
/// [`ThemeSource::User`]. Invalid or oversized files produce warnings without
/// aborting the rest of the catalog.
#[must_use]
pub fn load_themes(user_dir: &Path) -> ThemeLoadReport {
    let mut themes = builtin_themes();
    let mut warnings = Vec::new();

    let entries = match fs::read_dir(user_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ThemeLoadReport { themes, warnings };
        }
        Err(err) => {
            warnings.push(format!(
                "failed to read themes directory {}: {err}",
                user_dir.display()
            ));
            return ThemeLoadReport { themes, warnings };
        }
    };

    let mut json_paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
                    json_paths.push(path);
                }
            }
            Err(err) => warnings.push(format!("failed to read directory entry: {err}")),
        }
    }
    json_paths.sort();

    let mut user_loaded = 0usize;
    for path in json_paths {
        if user_loaded >= MAX_USER_THEMES {
            warnings.push(format!(
                "user theme cap of {MAX_USER_THEMES} reached; skipping remaining theme files"
            ));
            break;
        }
        let file_label = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("theme.json");
        match read_bounded_theme_file(&path) {
            Ok(raw) => match parse_theme_json(&raw, ThemeSource::User) {
                Ok(theme) => {
                    user_loaded += 1;
                    if let Some(existing) = themes.iter_mut().find(|item| item.id == theme.id) {
                        *existing = theme;
                    } else {
                        themes.push(theme);
                    }
                }
                Err(err) => warnings.push(format!("{file_label}: {err}")),
            },
            Err(err) => warnings.push(format!("{file_label}: {err}")),
        }
    }

    ThemeLoadReport { themes, warnings }
}

fn read_bounded_theme_file(path: &Path) -> Result<String, ThemeError> {
    let file = crate::orchestration::text_file::open_plain(path).map_err(ThemeError::Io)?;
    let meta = file.metadata().map_err(ThemeError::Io)?;
    if !meta.file_type().is_file() {
        return Err(ThemeError::NotRegularFile);
    }
    let mut buf = Vec::new();
    file.take((MAX_THEME_JSON_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(ThemeError::Io)?;
    if buf.len() > MAX_THEME_JSON_BYTES {
        return Err(ThemeError::JsonTooLarge {
            size: buf.len(),
            max: MAX_THEME_JSON_BYTES,
        });
    }
    String::from_utf8(buf).map_err(|_| ThemeError::InvalidUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_theme_json(id: &str, token_name: &str, token_value: &str) -> String {
        serde_json::json!({
            "id": id,
            "name": format!("Theme {id}"),
            "appearance": "dark",
            "author": "ZeroCode",
            "tokens": {
                token_name: token_value
            }
        })
        .to_string()
    }

    #[test]
    fn validates_hex_and_functional_colors() {
        let valid = [
            "#abc",
            "#abcd",
            "#1a1b26",
            "#1a1b26e6",
            "  #AABBCC  ",
            "rgb(255, 128, 0)",
            "rgba(10, 20, 30, 0.55)",
            "rgb(255 255 255 / 14%)",
            "hsl(220, 45%, 18%)",
            "hsla(220deg 45% 18% / 0.8)",
            "oklch(80.9% 0.105 251.813)",
            "oklch(0.72 0.14 250deg / 50%)",
            "oklab(0.65 -0.1 0.08)",
            "color(display-p3 0.12 0.56 0.91)",
            "color(display-p3 0.12 0.56 0.91 / 0.75)",
            "color(srgb 1 0.5 0)",
        ];
        for color in valid {
            let result = validate_color_value(color);
            assert!(
                result.is_ok(),
                "expected valid color `{color}`, got {result:?}"
            );
        }
    }

    #[test]
    fn rejects_css_injection_and_malformed_colors() {
        let invalid = [
            "",
            "   ",
            "red",
            "transparent",
            "var(--surface-deck)",
            "url(https://evil.test/track.png)",
            "URL(data:text/css,bad)",
            "#111111; background: red",
            "expression(alert(1))",
            "#111111 /* comment */",
            "#111111 }",
            "{ color: red }",
            "rgb(0, 0, 0); background: red",
            "rgb(0, 0, url(x))",
            "rgb(calc(1 + 1), 0, 0)",
            "color(evil-space 1 0 0)",
            "rgb(1px 2px 3px)",
            "#12",
            "#12345",
            "#gggggg",
            "#111111\n",
            "rgb(1, 2, 3)\0",
            "rgb(255 255 255 / 10% / 20%)",
            &format!("#{}", "a".repeat(96)),
        ];
        for color in invalid {
            assert!(
                validate_color_value(color).is_err(),
                "expected color `{color}` to be rejected"
            );
        }
    }

    #[test]
    fn validates_theme_ids_and_token_names() {
        assert!(validate_theme_id("tokyo-night").is_ok());
        assert!(validate_theme_id("theme-01").is_ok());
        assert!(validate_theme_id("Tokyo-Night").is_err());
        assert!(validate_theme_id("../escape").is_err());
        assert!(validate_theme_id("a/b").is_err());
        assert!(validate_theme_id("a\\b").is_err());
        assert!(validate_theme_id("").is_err());
        assert!(validate_theme_id(&"a".repeat(65)).is_err());

        assert!(validate_token_name("--surface-deck").is_ok());
        assert!(validate_token_name("--term-0").is_ok());
        assert!(validate_token_name("--a").is_ok());
        assert!(validate_token_name("--").is_err());
        assert!(validate_token_name("-surface-deck").is_err());
        assert!(validate_token_name("background").is_err());
        assert!(validate_token_name("--Surface-Deck").is_err());
        assert!(validate_token_name("--a_b").is_err());
        assert!(validate_token_name("--a;b").is_err());
        assert!(validate_token_name(&format!("--{}", "a".repeat(63))).is_err());
    }

    #[test]
    fn rejects_oversized_json_and_excess_tokens() {
        let oversized = format!(
            "{{\"id\":\"big\",\"name\":\"Big\",\"appearance\":\"dark\",\"tokens\":{{\"{}\":\"#000\"}}}}",
            "a".repeat(MAX_THEME_JSON_BYTES)
        );
        assert!(matches!(
            parse_theme_json(&oversized, ThemeSource::User),
            Err(ThemeError::JsonTooLarge { .. })
        ));

        let mut tokens = BTreeMap::new();
        for idx in 0..=MAX_THEME_TOKENS {
            tokens.insert(format!("--tok-{idx}"), "#112233".to_string());
        }
        let too_many = serde_json::json!({
            "id": "many-tokens",
            "name": "Many Tokens",
            "appearance": "dark",
            "tokens": tokens,
        })
        .to_string();
        assert!(matches!(
            parse_theme_json(&too_many, ThemeSource::User),
            Err(ThemeError::TooManyTokens { .. })
        ));
    }

    #[test]
    fn builtin_themes_are_valid_and_distinct() {
        let builtins = builtin_themes();
        assert_eq!(builtins.len(), 3);
        let ids: Vec<&str> = builtins.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["tokyo-night", "catppuccin-mocha", "solarized-light"]);
        assert_eq!(builtins[0].appearance, ThemeAppearance::Dark);
        assert_eq!(builtins[1].appearance, ThemeAppearance::Dark);
        assert_eq!(builtins[2].appearance, ThemeAppearance::Light);
        for theme in &builtins {
            assert_eq!(theme.source, ThemeSource::Builtin);
            assert!(theme.tokens.contains_key("--surface-deck"));
            assert!(theme.tokens.contains_key("--ink-chalk"));
            assert!(theme.tokens.contains_key("--edge-rule"));
            assert!(theme.tokens.contains_key("--term-screen-bg"));
        }
    }

    #[test]
    fn load_themes_handles_missing_dir_overrides_and_bad_files() {
        let missing = Path::new("/tmp/zerocode-nonexistent-themes-dir-test");
        let missing_report = load_themes(missing);
        assert_eq!(missing_report.themes.len(), 3);
        assert!(missing_report.warnings.is_empty());

        let temp = tempfile::tempdir().expect("temp themes dir");
        fs::write(
            temp.path().join("01-override-tokyo.json"),
            sample_theme_json("tokyo-night", "--surface-deck", "#10111a"),
        )
        .expect("write override");
        fs::write(
            temp.path().join("02-nord.json"),
            sample_theme_json("nord", "--surface-deck", "#2e3440"),
        )
        .expect("write nord");
        fs::write(temp.path().join("03-broken.json"), "{not-json").expect("write broken");
        fs::write(
            temp.path().join("04-injection.json"),
            sample_theme_json("evil", "--surface-deck", "#000; background: url(x)"),
        )
        .expect("write injection");
        fs::write(temp.path().join("ignored.txt"), "not a json theme").expect("write txt");

        let report = load_themes(temp.path());
        assert_eq!(report.themes.len(), 4);
        assert_eq!(report.warnings.len(), 2);

        let tokyo = report
            .themes
            .iter()
            .find(|theme| theme.id == "tokyo-night")
            .expect("overridden tokyo-night");
        assert_eq!(tokyo.source, ThemeSource::User);
        assert_eq!(
            tokyo.tokens.get("--surface-deck").map(String::as_str),
            Some("#10111a")
        );

        let nord = report
            .themes
            .iter()
            .find(|theme| theme.id == "nord")
            .expect("nord theme");
        assert_eq!(nord.source, ThemeSource::User);
    }

    #[test]
    fn load_themes_caps_user_themes_at_64() {
        let temp = tempfile::tempdir().expect("temp themes dir");
        for idx in 0..70 {
            let id = format!("user-theme-{idx:02}");
            fs::write(
                temp.path().join(format!("{idx:02}.json")),
                sample_theme_json(&id, "--surface-deck", "#111111"),
            )
            .expect("write theme");
        }
        let report = load_themes(temp.path());
        assert_eq!(report.themes.len(), 3 + MAX_USER_THEMES);
        assert_eq!(report.warnings.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn read_bounded_theme_file_rejects_fifo_without_blocking() {
        let temp = tempfile::tempdir().expect("temp themes dir");
        let fifo_path = temp.path().join("fifo.json");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("invoke mkfifo");
        assert!(status.success(), "mkfifo failed with {status}");

        assert!(matches!(
            read_bounded_theme_file(&fifo_path),
            Err(ThemeError::NotRegularFile)
        ));

        let report = load_themes(temp.path());
        assert_eq!(report.themes.len(), 3);
        assert_eq!(report.warnings.len(), 1);
    }

    #[test]
    fn read_bounded_theme_file_reports_io_and_invalid_utf8_variants() {
        let temp = tempfile::tempdir().expect("temp themes dir");
        let missing = temp.path().join("missing.json");
        assert!(matches!(
            read_bounded_theme_file(&missing),
            Err(ThemeError::Io(_))
        ));

        let invalid_utf8 = temp.path().join("bad-utf8.json");
        fs::write(&invalid_utf8, [0xff, 0xfe]).expect("write invalid utf8");
        assert!(matches!(
            read_bounded_theme_file(&invalid_utf8),
            Err(ThemeError::InvalidUtf8)
        ));
    }
}
