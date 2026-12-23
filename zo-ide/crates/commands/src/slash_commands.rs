use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceRewindAction {
    List,
    Restore {
        turn_index: usize,
        force: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    /// Bounded closed-loop automation: act, validate, and repair until the goal
    /// succeeds or a stop condition is reached.
    Goal {
        command: GoalCommand,
    },
    /// Session-local recurring prompt scheduler.
    Loop {
        command: LoopCommand,
    },
    Rewind {
        action: WorkspaceRewindAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    /// Show the active goal and validator status.
    Status,
    /// Start a new bounded goal loop.
    Start { goal: String, options: GoalOptions },
    /// Run validators without asking the model to act first.
    Verify,
    /// Temporarily stop automatic follow-up turns.
    Pause,
    /// Resume a paused goal and enqueue/execute the next action turn.
    Resume,
    /// Cancel and forget the active goal.
    Clear,
    /// Show recent goal outcomes recorded in this session.
    History,
    /// Replace the goal text while keeping the current validator/limit config.
    Edit { goal: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GoalOptions {
    pub checks: Vec<String>,
    pub max_turns: Option<u32>,
    pub token_budget: Option<u64>,
    /// `--allow-writes` opt-in: when set, the goal's unattended turns but the
    /// plan inherit the session's permission mode and rules instead of being
    /// held read-only + propose-only. Defaults to `false` (the safe unattended
    /// default), so an omitted flag keeps a goal read-only — except in a
    /// session with Full Access, whose mode every unattended turn keeps.
    pub allow_writes: bool,
    pub no_plan: bool,
    pub until: Option<String>,
    pub every: Option<DurationSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopCommand {
    /// List active session loops.
    List,
    /// Show all active loops or one specific loop id.
    Status { id: Option<String> },
    /// Start a fixed-count loop: `/loop 5 <prompt>`.
    StartFixedCount { count: u32, prompt: String },
    /// Start immediately and let `loop_schedule` choose later wakeups.
    StartDynamic { prompt: String },
    /// Start an interval loop: `/loop every 10m <prompt>`.
    StartInterval { every: DurationSpec, prompt: String },
    /// Start a polling file-watch loop: `/loop watch <glob> <prompt>`.
    StartWatch { glob: String, prompt: String },
    /// Poll a shell condition and run a final iteration when it succeeds.
    StartUntil { check: String, prompt: String },
    /// Run a loop once immediately.
    RunNow { id: Option<String> },
    /// Pause one loop.
    Pause { id: Option<String> },
    /// Resume one loop.
    Resume { id: Option<String> },
    /// Stop one loop, the most recent loop, or every loop.
    Stop { id: Option<String>, all: bool },
    /// Remove stopped loops from the in-memory list.
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationSpec {
    pub raw: String,
    pub duration: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandParseError {
    message: String,
}

impl SlashCommandParseError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for SlashCommandParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SlashCommandParseError {}

impl SlashCommand {
    pub fn parse(input: &str) -> Result<Option<Self>, SlashCommandParseError> {
        let trimmed = input.trim();
        if !trimmed.starts_with('/') {
            return Ok(None);
        }

        let mut parts = trimmed.trim_start_matches('/').split_whitespace();
        let command = parts.next().unwrap_or_default();
        let args = parts.collect::<Vec<_>>();
        let remainder = remainder_after_command(trimmed, command);

        Ok(Some(match command {
            "goal" => SlashCommand::Goal {
                command: parse_goal_command(remainder.as_deref())?,
            },
            "loop" => SlashCommand::Loop {
                command: parse_loop_command(remainder.as_deref())?,
            },
            "rewind" => SlashCommand::Rewind {
                action: match args.as_slice() {
                    [] => WorkspaceRewindAction::List,
                    [turn] => WorkspaceRewindAction::Restore {
                        turn_index: parse_rewind_turn(turn)?,
                        force: false,
                    },
                    [turn, "force"] => WorkspaceRewindAction::Restore {
                        turn_index: parse_rewind_turn(turn)?,
                        force: true,
                    },
                    _ => return Err(rewind_usage_error()),
                },
            },
            _ => return Ok(None),
        }))
    }
}

fn parse_rewind_turn(turn: &str) -> Result<usize, SlashCommandParseError> {
    turn.parse::<usize>()
        .ok()
        .filter(|turn| *turn > 0)
        .ok_or_else(rewind_usage_error)
}

fn rewind_usage_error() -> SlashCommandParseError {
    SlashCommandParseError::new("Usage: /rewind [<turn> [force]]")
}

fn parse_goal_command(remainder: Option<&str>) -> Result<GoalCommand, SlashCommandParseError> {
    let Some(raw) = remainder.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(GoalCommand::Status);
    };
    let words = shell_words(raw).map_err(|error| command_error(&error, "goal", GOAL_USAGE))?;
    let Some(first) = words.first().map(String::as_str) else {
        return Ok(GoalCommand::Status);
    };
    if words.len() == 1 {
        match first {
            "status" | "show" => return Ok(GoalCommand::Status),
            "verify" | "check" => return Ok(GoalCommand::Verify),
            "pause" => return Ok(GoalCommand::Pause),
            "resume" => return Ok(GoalCommand::Resume),
            "clear" | "reset" | "cancel" | "stop" | "off" | "none" | "--clear" | "삭제"
            | "해제" | "초기화" => return Ok(GoalCommand::Clear),
            "history" | "log" => return Ok(GoalCommand::History),
            _ => {}
        }
    }
    match first {
        "edit" => {
            let goal = words[1..].join(" ").trim().to_string();
            if goal.is_empty() {
                return Err(usage_error("goal", "edit <goal text>"));
            }
            Ok(GoalCommand::Edit { goal })
        }
        "start" | "set" => parse_goal_start(&words[1..]),
        _ => parse_goal_start(&words),
    }
}

const GOAL_USAGE: &str = "[status|verify|pause|resume|clear|history|edit <goal>|<goal> [--check <validator>|--until <command>] [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]] (a goal runs read-only without --allow-writes unless the session has Full Access)";

/// Reject a malformed `--check` value at parse time (`GoalCheck`): a typo in
/// a known prefix like `cargo:tests` would otherwise be demoted to a command
/// that can only fail, removing objective validation from the goal.
fn validate_goal_check(check: &str) -> Result<(), SlashCommandParseError> {
    if check.trim().is_empty() {
        return Err(usage_error("goal", GOAL_USAGE));
    }
    crate::goal_checks::GoalCheck::parse(check)
        .map(|_| ())
        .map_err(|usage| usage_error("goal", usage))
}

fn parse_goal_start(words: &[String]) -> Result<GoalCommand, SlashCommandParseError> {
    let mut options = GoalOptions::default();
    let mut goal_parts = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = &words[index];
        if word == "--check" || word == "-c" {
            index += 1;
            let Some(check) = words.get(index) else {
                return Err(usage_error("goal", GOAL_USAGE));
            };
            validate_goal_check(check)?;
            options.checks.push(check.clone());
        } else if let Some(check) = word.strip_prefix("--check=") {
            validate_goal_check(check)?;
            options.checks.push(check.to_string());
        } else if word == "--max-turns" || word == "--turns" {
            index += 1;
            let Some(turns) = words.get(index) else {
                return Err(usage_error("goal", GOAL_USAGE));
            };
            options.max_turns = Some(parse_positive_u32("goal", turns, "max turns")?);
        } else if let Some(turns) = word.strip_prefix("--max-turns=") {
            options.max_turns = Some(parse_positive_u32("goal", turns, "max turns")?);
        } else if let Some(turns) = word.strip_prefix("--turns=") {
            options.max_turns = Some(parse_positive_u32("goal", turns, "max turns")?);
        } else if word == "--token-budget" {
            index += 1;
            let Some(value) = words.get(index) else {
                return Err(usage_error("goal", GOAL_USAGE));
            };
            options.token_budget =
                Some(u64::from(parse_positive_u32("goal", value, "token budget")?));
        } else if let Some(value) = word.strip_prefix("--token-budget=") {
            options.token_budget =
                Some(u64::from(parse_positive_u32("goal", value, "token budget")?));
        } else if word == "--allow-writes" {
            // Opt out of the unattended read-only default: this goal's action and
            // repair turns inherit the session's write permission. A bare boolean
            // flag with no value.
            options.allow_writes = true;
        } else if word == "--no-plan" {
            options.no_plan = true;
        } else if word == "--until" {
            index += 1;
            let Some(command) = words.get(index) else {
                return Err(usage_error("goal", GOAL_USAGE));
            };
            options.until = Some(command.clone());
        } else if let Some(command) = word.strip_prefix("--until=") {
            if command.trim().is_empty() {
                return Err(usage_error("goal", GOAL_USAGE));
            }
            options.until = Some(command.to_string());
        } else if word == "--every" {
            index += 1;
            let Some(duration) = words.get(index) else {
                return Err(usage_error("goal", GOAL_USAGE));
            };
            options.every = Some(parse_duration_spec(duration)?);
        } else if let Some(duration) = word.strip_prefix("--every=") {
            options.every = Some(parse_duration_spec(duration)?);
        } else {
            goal_parts.push(word.clone());
        }
        index += 1;
    }
    let goal = goal_parts.join(" ").trim().to_string();
    if goal.is_empty() {
        return Err(usage_error("goal", GOAL_USAGE));
    }
    if options.until.is_some() && !options.checks.is_empty() {
        return Err(command_error(
            "Choose --until or --check for one goal; they are alternate completion policies.",
            "goal",
            GOAL_USAGE,
        ));
    }
    Ok(GoalCommand::Start { goal, options })
}

/// The overnight-protocol footer appended to every recipe preset template: each
/// iteration must leave a "what I did / what awaits your decision" record in the
/// team inbox `digest` channel (the morning digest) and push any must-read
/// finding to the user. Kept as a shared constant so the three presets stay in
/// lockstep.
const PRESET_OVERNIGHT_PROTOCOL: &str = "Overnight protocol: at the end of each iteration, record (a) what you did and (b) what is awaiting the user's decision via TeamInboxPost (channel: \"digest\", source: \"zo-loop\"). Push any finding the user must see verbatim to the user with send_to_user. These loops only propose: do not edit files — leave changes as proposals.";

/// A `/loop` recipe preset: a curated recurring loop the user starts with a
/// single alias (`/loop ci`, `/loop pr`, `/loop audit`). Each carries a default
/// interval and a prompt template ending in [`PRESET_OVERNIGHT_PROTOCOL`]. The
/// presets only propose: the host holds them read-only unless the user opts
/// into writes with `--allow-writes` or the session has Full Access, whose
/// mode every unattended turn keeps — so the prompt, not the hold, is what
/// asks for proposals in every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopPreset {
    Ci,
    Pr,
    Audit,
}

impl LoopPreset {
    fn from_token(token: &str) -> Option<Self> {
        match token {
            "ci" => Some(Self::Ci),
            "pr" => Some(Self::Pr),
            "audit" => Some(Self::Audit),
            _ => None,
        }
    }

    /// Default recurring interval for this preset.
    fn interval(self) -> &'static str {
        match self {
            Self::Ci => "5m",
            Self::Pr => "10m",
            Self::Audit => "30m",
        }
    }

    /// The curated body of the preset's prompt (the overnight-protocol footer is
    /// appended by [`Self::into_command`]).
    fn template_body(self) -> &'static str {
        match self {
            Self::Ci => "Check the latest CI status with `gh run list` and `gh run view`. If a run failed, read the failing logs and diagnose the root cause. Do NOT write code fixes — write up the diagnosis and a proposed fix as a proposal and record it via TeamInboxPost (channel: \"digest\"). If CI is green, record a brief green note instead.",
            Self::Pr => "Collect unanswered review comments on the open PRs with `gh api repos/{owner}/{repo}/pulls/<n>/comments` (resolve owner/repo from `gh repo view`). For each unresolved comment, draft a reply — do NOT post it. Record the drafts via TeamInboxPost (channel: \"digest\").",
            Self::Audit => "Audit the workspace: gather cargo clippy/test signals, and scan for dead code, TODO/FIXME markers, and suspicious patterns. Record findings ordered by severity via TeamInboxPost (channel: \"digest\").",
        }
    }

    /// Expand the preset (plus any user modifiers) into a recurring interval loop.
    /// Modifiers such as `--max-runs 10` are placed BEFORE the template so the
    /// host's `split_loop_budget_flags` (which only consumes leading flags)
    /// still parses them; the template's prose then ends the flag scan.
    fn into_command(self, modifiers: &str) -> Result<LoopCommand, SlashCommandParseError> {
        let template = format!("{} {PRESET_OVERNIGHT_PROTOCOL}", self.template_body());
        let modifiers = modifiers.trim();
        let prompt = if modifiers.is_empty() {
            template
        } else {
            format!("{modifiers} {template}")
        };
        Ok(LoopCommand::StartInterval {
            every: parse_duration_spec(self.interval())?,
            prompt,
        })
    }
}

fn parse_loop_command(remainder: Option<&str>) -> Result<LoopCommand, SlashCommandParseError> {
    let Some(raw) = remainder.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(LoopCommand::List);
    };
    // Only the leading sub-command/count token is structured. A loop PROMPT is
    // free text — it may contain apostrophes (`don't`), quotes, backslashes, and
    // runs of spaces — so it is taken verbatim and is NEVER shell-tokenized
    // (which used to turn `/loop 3 don't stop` into an "unclosed quote" usage
    // error). A single pair of wrapping quotes around the prompt is stripped for
    // ergonomics; everything else is preserved exactly.
    //
    // When the leading token is neither a recognized sub-command nor a count,
    // the entire remainder is a dynamic loop prompt. Its first turn is
    // immediate; later wakeups come from the turn-scoped `loop_schedule` tool.
    let (first, rest) = split_first_word(raw);
    // Recipe presets expand a single alias (`/loop ci|pr|audit [modifiers…]`) to a
    // curated recurring interval loop before the generic sub-command table below.
    if let Some(preset) = LoopPreset::from_token(first) {
        return preset.into_command(rest);
    }
    match first {
        "list" | "ls" => Ok(LoopCommand::List),
        "status" | "show" => Ok(LoopCommand::Status {
            id: first_token_opt(rest),
        }),
        "every" | "interval" => {
            let (every, prompt) = split_first_word(rest);
            let prompt = unquote(prompt).to_string();
            if every.is_empty() || prompt.is_empty() {
                return Err(usage_error("loop", LOOP_USAGE));
            }
            Ok(LoopCommand::StartInterval {
                every: parse_duration_spec(every)?,
                prompt,
            })
        }
        "watch" => {
            // The glob may itself be quoted (e.g. `'crates/**/*.rs'`) so it is
            // taken as a quote-aware token; the remainder is the verbatim prompt.
            let (glob, prompt_rest) = take_token(rest);
            let prompt = unquote(prompt_rest).to_string();
            if glob.trim().is_empty() || prompt.is_empty() {
                return Err(usage_error("loop", LOOP_USAGE));
            }
            Ok(LoopCommand::StartWatch { glob, prompt })
        }
        "until" => {
            let (check, prompt_rest) = take_token(rest);
            let prompt = unquote(prompt_rest).to_string();
            if check.trim().is_empty() || prompt.is_empty() {
                return Err(usage_error("loop", LOOP_USAGE));
            }
            Ok(LoopCommand::StartUntil { check, prompt })
        }
        "run" | "run-now" | "now" => Ok(LoopCommand::RunNow {
            id: first_token_opt(rest),
        }),
        "pause" => Ok(LoopCommand::Pause {
            id: first_token_opt(rest),
        }),
        "resume" => Ok(LoopCommand::Resume {
            id: first_token_opt(rest),
        }),
        "stop" | "cancel" => Ok(LoopCommand::Stop {
            all: rest
                .split_whitespace()
                .any(|word| word == "--all" || word == "all"),
            id: rest
                .split_whitespace()
                .find(|word| *word != "--all" && *word != "all")
                .map(str::to_string),
        }),
        "clear" => Ok(LoopCommand::Clear),
        count if !count.is_empty() && count.chars().all(|ch| ch.is_ascii_digit()) => {
            let count = parse_positive_u32("loop", count, "count")?;
            let prompt = unquote(rest).to_string();
            if prompt.is_empty() {
                return Err(usage_error("loop", LOOP_USAGE));
            }
            Ok(LoopCommand::StartFixedCount { count, prompt })
        }
        // No leading sub-command or count: keep the first word and use dynamic
        // scheduling after the immediate first iteration.
        _ => {
            let prompt = unquote(raw).to_string();
            if prompt.is_empty() {
                return Err(usage_error("loop", LOOP_USAGE));
            }
            Ok(LoopCommand::StartDynamic { prompt })
        }
    }
}

/// Split off the first whitespace-delimited token, returning `(token, rest)`
/// with `rest` left-trimmed. Used for structured leading tokens (sub-command,
/// count, duration) that never contain quotes; the caller keeps `rest` verbatim.
fn split_first_word(input: &str) -> (&str, &str) {
    let s = input.trim_start();
    match s.find(char::is_whitespace) {
        Some(idx) => (&s[..idx], s[idx..].trim_start()),
        None => (s, ""),
    }
}

/// First whitespace token of `rest` as an optional owned id (for status/run/
/// pause/resume, whose argument is a single bare id).
fn first_token_opt(rest: &str) -> Option<String> {
    rest.split_whitespace().next().map(str::to_string)
}

/// Take the first token honoring a leading `'...'`/`"..."` quoted run (quotes
/// removed, inner spaces kept); otherwise a whitespace-delimited word. Returns
/// `(token, rest)` with `rest` left-trimmed. An unclosed quote is lenient: the
/// remainder becomes the token rather than an error.
fn take_token(input: &str) -> (String, &str) {
    let s = input.trim_start();
    let mut chars = s.char_indices();
    if let Some((_, q)) = chars.next().filter(|&(_, c)| c == '\'' || c == '"') {
        for (i, c) in chars {
            if c == q {
                return (s[1..i].to_string(), s[i + c.len_utf8()..].trim_start());
            }
        }
        return (s[1..].to_string(), "");
    }
    match s.find(char::is_whitespace) {
        Some(idx) => (s[..idx].to_string(), s[idx..].trim_start()),
        None => (s.to_string(), ""),
    }
}

/// Strip exactly one pair of wrapping quotes from a free-text value when the
/// whole string is a single quoted span (so `"check CI"` → `check CI`), while
/// leaving prose with internal quotes/apostrophes untouched (`don't stop`,
/// `say "hi"`).
fn unquote(value: &str) -> &str {
    let s = value.trim();
    let first = s.chars().next();
    let last = s.chars().next_back();
    if let (Some(q @ ('"' | '\'')), Some(l)) = (first, last) {
        if q == l && s.len() >= 2 {
            let inner = &s[1..s.len() - 1];
            if !inner.contains(q) {
                return inner;
            }
        }
    }
    s
}

const LOOP_USAGE: &str = "[list|status [id]|ci|pr|audit [modifiers]|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run [id]|pause [id]|resume [id]|stop [id|--all]|clear] (a loop runs read-only unless its prompt starts with --allow-writes or the session has Full Access; presets ci/pr/audit only propose)";

fn parse_positive_u32(
    command: &str,
    value: &str,
    label: &str,
) -> Result<u32, SlashCommandParseError> {
    let parsed = value
        .parse::<u32>()
        .map_err(|_| command_error(&format!("Invalid {label}: `{value}`."), command, ""))?;
    if parsed == 0 {
        return Err(command_error(
            &format!("Invalid {label}: must be greater than zero."),
            command,
            "",
        ));
    }
    Ok(parsed)
}

fn parse_duration_spec(value: &str) -> Result<DurationSpec, SlashCommandParseError> {
    let duration = parse_duration(value).ok_or_else(|| {
        command_error(
            &format!("Invalid duration `{value}`. Use values like 30s, 5m, 1h, or 1d."),
            "loop",
            LOOP_USAGE,
        )
    })?;
    if duration.is_zero() {
        return Err(command_error(
            "Interval must be greater than zero.",
            "loop",
            LOOP_USAGE,
        ));
    }
    Ok(DurationSpec {
        raw: value.to_string(),
        duration,
    })
}

fn parse_duration(value: &str) -> Option<Duration> {
    let mut total = Duration::ZERO;
    let mut digits = String::new();
    let mut saw_unit = false;
    for ch in value.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        if digits.is_empty() {
            return None;
        }
        let amount = digits.parse::<u64>().ok()?;
        digits.clear();
        let seconds = match ch {
            's' | 'S' => amount,
            'm' | 'M' => amount.checked_mul(60)?,
            'h' | 'H' => amount.checked_mul(60 * 60)?,
            'd' | 'D' => amount.checked_mul(24 * 60 * 60)?,
            _ => return None,
        };
        total = total.checked_add(Duration::from_secs(seconds))?;
        saw_unit = true;
    }
    if !digits.is_empty() || !saw_unit || total.is_zero() {
        return None;
    }
    Some(total)
}

fn shell_words(input: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(ch) = chars.next() {
        match ch {
            c if quote == Some(c) => quote = None,
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                } else {
                    current.push('\\');
                }
            }
            // Only `"` groups tokens. A bare `'` is a literal apostrophe so a
            // natural-language argument (`fix it's broken`) no longer trips an
            // "unclosed quote" error; explicit grouping uses double quotes.
            '"' if quote.is_none() => quote = Some(ch),
            c if quote.is_none() && c.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if let Some(q) = quote {
        return Err(format!("Unclosed quote `{q}` in slash command."));
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

/// The help block under an error that names `goal`.
const GOAL_HELP: &str = concat!(
    "/goal\n",
    "  Summary          Run a bounded goal loop with typed validation and repair; read-only without --allow-writes unless the session has Full Access\n",
    "  Usage            /goal [status|verify|pause|resume|clear|history|<goal> (--check <validator>|--until <command>) [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]]\n",
    "  Category         Session & visibility\n",
    "  Availability    Live session only\n",
    "  Side effect      Reads or updates session state\n",
    "  Risk             Medium: requires live runtime/session state",
);

/// The help block under an error that names `loop`; a bad `--every` on `/goal`
/// is one.
const LOOP_HELP: &str = concat!(
    "/loop\n",
    "  Summary          Create or manage session-local recurring prompt loops; read-only unless the prompt starts with --allow-writes or the session has Full Access\n",
    "  Usage            /loop [list|status|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run|pause|resume|stop]\n",
    "  Category         Session & visibility\n",
    "  Availability    Live session only\n",
    "  Side effect      Reads or updates session state\n",
    "  Risk             Medium: requires live runtime/session state",
);

fn usage_error(command: &str, argument_hint: &str) -> SlashCommandParseError {
    let usage = format!("/{command} {argument_hint}");
    let usage = usage.trim_end().to_string();
    command_error(&format!("Usage: {usage}"), command, &usage)
}

fn command_error(message: &str, command: &str, usage: &str) -> SlashCommandParseError {
    let help = if command == "goal" { GOAL_HELP } else { LOOP_HELP };
    SlashCommandParseError::new(format!("{message}\n  Usage            {usage}\n\n{help}"))
}

pub(crate) fn remainder_after_command(input: &str, command: &str) -> Option<String> {
    input
        .trim()
        .strip_prefix(&format!("/{command}"))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod loop_budget_tests {
    use std::time::Duration;

    use super::{GoalCommand, LoopCommand, SlashCommand, parse_loop_command};

    #[test]
    fn fixed_count_policy_is_left_to_the_autonomy_limit_table() {
        let parsed = SlashCommand::parse("/loop 51 bounded work")
            .expect("parse should succeed")
            .expect("slash command expected");
        assert_eq!(
            parsed,
            SlashCommand::Loop {
                command: LoopCommand::StartFixedCount {
                    count: 51,
                    prompt: "bounded work".to_string(),
                }
            }
        );

        assert!(parse_loop_command(Some("51 too many runs")).is_ok());
    }

    #[test]
    fn recurring_interval_accepts_the_one_second_e2e_cadence() {
        for spec in ["1s", "5m", "1h"] {
            let parsed = SlashCommand::parse(&format!("/loop every {spec} keep working"))
                .expect("parse should succeed")
                .expect("slash command expected");
            assert!(
                matches!(
                    parsed,
                    SlashCommand::Loop {
                        command: LoopCommand::StartInterval { .. }
                    }
                ),
                "`every {spec}` must be accepted"
            );
        }
    }

    #[test]
    fn bare_prompt_selects_dynamic_scheduling() {
        assert_eq!(
            SlashCommand::parse("/loop monitor CI")
                .expect("parse")
                .expect("command"),
            SlashCommand::Loop {
                command: LoopCommand::StartDynamic {
                    prompt: "monitor CI".to_string(),
                }
            }
        );
    }

    #[test]
    fn goal_policy_flags_do_not_leak_into_the_objective() {
        let parsed = SlashCommand::parse(
            "/goal deploy safely --until \"test -f ready\" --every 30s --no-plan",
        )
        .expect("parse")
        .expect("command");
        let SlashCommand::Goal {
            command: GoalCommand::Start { goal, options },
        } = parsed
        else {
            panic!("expected goal start");
        };
        assert_eq!(goal, "deploy safely");
        assert_eq!(options.until.as_deref(), Some("test -f ready"));
        assert_eq!(options.every.map(|every| every.duration), Some(Duration::from_secs(30)));
        assert!(options.no_plan);
    }

    #[test]
    fn until_loop_keeps_the_condition_separate_from_the_prompt() {
        assert_eq!(
            SlashCommand::parse("/loop until 'test -f ready' announce deployment")
                .expect("parse")
                .expect("command"),
            SlashCommand::Loop {
                command: LoopCommand::StartUntil {
                    check: "test -f ready".to_string(),
                    prompt: "announce deployment".to_string(),
                }
            }
        );
    }
}
