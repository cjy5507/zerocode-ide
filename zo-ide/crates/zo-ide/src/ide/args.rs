//! `zo-ide` 명령줄 — 손으로 쓴 작은 파서(의존 추가 없음).
//!
//! Input validation precedes provider/bootstrap work. Invocation-only controls
//! do not change saved defaults or a teammate's carried contract.

use std::path::PathBuf;
use std::time::Duration;

use runtime::PermissionMode;

use crate::effort::Effort;
use crate::permission_mode::{normalize_permission_mode, permission_mode_from_label};
use crate::session::plain_session::OpenOptions;

pub const USAGE: &str = "\
zo [<prompt>…] [--prompt-file <file|->] [--model <alias>] [--permission-mode <mode>] [--effort <level>]
       [--resume [<id|latest|name|path>]] [--continue] [--mcp-config <file>] [--settings <file>] [--cwd <dir>]
       [--no-spawn] [--allowed-tools <names>] [--show-thinking] [--verbose-stderr]
       [--teammate <dir> [--resume-transcript <path>]] [--launch-contract <version>]
       [--classifier-fallback off|ask|auto]
       [--events-bind <addr>] [-p|--plain] [--json] [--stdin-lines] [--last-message <file>]
       [--loop-every <duration>|--loop-until <command>] [--loop-max <runs>] [--allow-writes]
       [--output-schema <file> --last-message <file>] [--max-turns <iterations>] [--max-output-tokens <tokens>]
       [--add-dir <dir>]… [--worktree <path>]
       [--status] [--prompt-input] [--orchestration-accuracy] [--version] [--help]
zo --doctor (checks sign-ins, the model, MCP settings, hooks and the prompt cache; opens no session)
zo models [--refresh] [--json]
zo commands [--json]
zo session list|fork|rename|export (zo session --help for arguments)
zo review --uncommitted|--base <ref>|--commit <ref> [--model <alias>] [--effort <level>] [--json]
zo plugin list|get|install|validate|enable|disable|uninstall|update [<id|source>] [--json] [--cwd <dir>]
zo hooks list|show|test <event> [--tool <name>] [--input <json>] [--json] [--cwd <dir>]
zo mcp diagnose|list|get|add|remove|login|logout [<name>] [--url <url>|-- <command>…] [--env K=V] [--header K=V]
       [--transport stdio|http|sse|ws] [--scopes <a,b>] [--project [--trust]] [--cwd <dir>] [--json]
zo settings secrets [check|move …] | zo settings trust-local [--forget] [--cwd <dir>] (zo settings --help for arguments)
zo build [--build <id> …] [--step <step>] [--label <text>] | zo build stop|approve [--build <id> …]
zo build report begin|step|stalled|end --build <id> [...] [--cwd <dir>]
zo line run|add|wait|list|log|retry|withdraw|front|stop|pause|resume|forget|restore (`zo line` alone prints the arguments)
zo cron ensure|show|remove --description <name> [--schedule <expr>] [--prompt <text>|--prompt-file <path|->] [--cwd <dir>]
zo vault search <words…> [--limit <n>] [--layer <name>] [--json] [--vault <dir>] [--cwd <dir>]
zo vault source add <folder> [--layer <name>] | list | remove <folder|layer>
zo vault path <from> <to> [--k <n>] [--json] [--vault <dir>] [--cwd <dir>]
zo jev summary|ask|choose|score|decide|definition|review|outcome|export|archive|decisions
       (zo jev --help for arguments)
zo scoreboard [--since <n>m|<n>h|<n>d] [--baseline <file>] [--write-baseline] [--file-tasks] [--defer <file>]
       [--home <dir>] [--lane-logs <dir>] [--flakes <file>] [--calm-load <n>]

  --permission-mode  read-only | workspace-write | danger-full-access
                     (Claude Code aliases plan/default/acceptEdits/bypassPermissions accepted)
  --effort           off | low | medium | high | xhigh | max | ultra | smart
  --resume           restore a session; with no id, list recent sessions and exit
  --continue, -c     restore the most recent session (same as --resume latest)
  --orchestration-accuracy
                     print the cwd project's orchestration accuracy report as
                     one JSON line (the window's board card execs this) and exit
  --no-spawn         turn off zo's own Agent/SpawnMultiAgent/Workflow/Task tools
                     (they are on by default: a sub-agent keeps its reading out
                     of this session's context, which is what a long session
                     needs; the window's ledger still owns pane-level workers)
  --allowed-tools    the only tools this session has, comma-separated (e.g.
                     Computer): nothing else is advertised, and a call to any
                     other tool is refused before it runs. A deferred tool
                     named here is advertised from the first request
  --classifier-fallback
                     when a provider's safety classifier declines a turn twice,
                     off: never switch models; ask (default): ask before this
                     turn continues on the category's route; auto: switch and
                     say so. Over the setting smart.classifierFallback; a
                     question nobody answers or nobody can be asked is not a
                     yes — the turn stays on the chosen model. Under auto, a
                     turn whose model sent only malformed answers also goes
                     on at the quota fallback's model (smart.quotaFallback)
  --launch-contract  exact launch (version 1): validate --model/--effort
                     against the published catalog before the session opens
                     and either launch exactly as asked or exit 4 with a named
                     reason (unsupported-effort, unsupported-model, …); never
                     clamp, demote or switch provider
  --teammate         run the brief in <dir> as somebody's teammate: the first
                     turn from the brief, the answer written back beside it
                     (result.json), then WAIT for the parent's next words over
                     the events channel (result-<n>.json per turn) until the
                     parent closes this pane, its channel disappears, or the
                     idle budget runs out (result-final.json). This is what a
                     parent zo starts in a pane of its own when its `Agent`
                     tool runs in panes mode (`ZO_SUBAGENT_MODE`); it implies
                     --no-spawn, because a teammate does not start teammates
  --resume-transcript
                     with --teammate: continue this transcript instead of
                     starting fresh — a teammate re-cut after its pane closed
  --plain, -p        skip the interactive front-end and print the append-only
                     transcript even on a terminal (what a pipe gets, in colour)
  --json             emit one JSON object per line instead of prose — the
                     contract another program drives a long run with. Implies
                     --plain; nothing is folded, summarized or coloured. The
                     first line names the session, for --resume
  --stdin-lines      run a pipe line by line, each line a prompt, a slash command
                     or a steer of the running turn, while the pipe stays open.
                     Without it a pipe with no prompt beside it is read to its
                     end as one prompt (one line that starts with / is still a
                     command). --events-bind reads line by line too
  --last-message     write the final assistant message to this file (also with
                     --json), so a caller reads one answer without parsing
  --prompt-file      read one UTF-8 prompt from a file, or - for all stdin;
                     conflicts with positional text. Text piped in beside a
                     prompt or a prompt file goes with it, marked <stdin>
  --output-schema    JSON Schema file (also --json-schema); requires --last-message.
                     Only a validated final JSON value is written there. Local
                     schema references work; external retrieval is disabled.
  --max-turns        foreground model/tool iterations across this invocation;
                     helpers and compaction have separate runtime accounting
  --max-output-tokens
                     foreground runtime output tokens across this invocation;
                     checked between provider requests and on final completion.
                     A response may exceed the cap, which fails without truncation.
                     These limits are circuit breakers, not dollar spending caps.
  --add-dir          additional existing workspace root for this invocation;
                     paths are canonicalized; deny rules and the mode still apply
  --worktree         create or select a git worktree at this path before startup
  --loop-every       repeat the prompt at this interval
  --loop-until       repeat it until this read-only command succeeds;
                     the command runs before each turn
  --loop-max         bound the run count (defaults to autonomy.maxLoopRuns)
  --allow-writes     let the loop's turns use the session's permission mode;
                     without it they run read-only unless it has full access
  --verbose-stderr   keep stderr on the terminal. By default an interactive run
                     sends it to ~/.zo/logs/zo-ide.log so credential notes,
                     retention sweeps and panics stay out of the pane
  --events-bind      open the IDE events channel on a loopback address (e.g.
                     127.0.0.1:8788, or :0 to let the kernel pick). Interactive
                     TUI runs open :0 automatically; headless runs do not
  --status           open the session, print one status line, exit (engine smoke)
  --prompt-input     open the session, print the fixed harness the model is
                     shown (system core / tool schemas / skill index /
                     reminders, per piece, against the r15 budget), exit
  mcp                the configured MCP servers, without opening a session:
                     `list`/`get` render what ConfigLoader merged (a project
                     server the supply-chain gate skipped is shown as
                     untrusted, with the document that declared it),
                     `add`/`remove` write one server into ~/.zo/settings.json
                     or, with --project, <cwd>/.zo/settings.json — where the
                     server stays gated until --trust records that one name in
                     the project's trust record — and `login`/`logout` hold a
                     remote server's OAuth token
  models             print the live model catalog: shipped rows, what the
                     connected providers serve today, and where each family
                     alias (fable, opus, sol, gemini-flash, …) points.
                     --refresh asks the providers now instead of trusting the
                     cache; settings `modelUpdatePolicy` (auto|notify|pinned)
                     decides whether aliases follow a new release";

/// Flags zo took once and no longer offers, each with what zo does instead.
/// The parser still takes them, so a pipe that passes one keeps running;
/// `USAGE` leaves them out, and `main` says so once on stderr
/// ([`retired_notice`]).
pub const RETIRED_FLAGS: &[(&str, &str)] = &[("--render-markdown", "the answer prints as plain text")];

/// The stderr line for a retired flag the command line gave.
#[must_use]
pub fn retired_notice((flag, instead): (&str, &str)) -> String {
    format!("[zo] {flag} was removed; {instead}")
}

/// 렌더러에 넘기는 표시 옵션.
///
/// 넷 다 독립된 on/off 플래그다 — enum 으로 묶으면 조합이 곱해진다.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderFlags {
    /// `--show-thinking`. The pipe front keeps thinking hidden without it
    /// (`codex exec` runs with reasoning summaries off); the interactive
    /// front shows thinking by default and reads the `showThinking` setting
    /// and `/thinking` on top of this flag (`tui::thinking`, t-5872).
    pub show_thinking: bool,
    /// stderr 를 터미널에 그대로 둘지. 기본(거짓)은 로그 파일로 돌린다 —
    /// `run_loop::install_stderr_redirect` 참고.
    pub verbose_stderr: bool,
    /// 참이면 터미널에서도 대화형 프런트(`tui`) 대신 append-only 경로를 쓴다.
    /// 파이프 골든과 같은 글을 사람이 눈으로 볼 때의 문이다(터미널이라 색이 붙는다).
    pub plain: bool,
    /// 산문 대신 이벤트마다 JSON 한 줄. 사람이 아니라 프로그램이 읽는 출력이라
    /// 대화형 프런트를 켤 수 없다 — 파서가 `--plain` 을 함께 세운다.
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Repl,
    Status,
    /// `--prompt-input`: open the session, print the fixed-harness accounting,
    /// exit. A diagnostic, so it costs no provider request.
    PromptInput,
    /// `--resume` with no id: print the recent-session list and exit.
    Sessions,
    /// `zo models`: print the live model catalog and exit. `refresh` asks the
    /// providers now instead of trusting the discovery cache.
    Models { refresh: bool },
    /// `zo commands`: print the slash commands this binary handles
    /// (`slash::Slash::CATALOG`, name and description) and exit. The window's
    /// composer palette reads it, so the list a person sees in the GUI is the
    /// one this very binary answers to — never a copy kept elsewhere.
    Commands,
    Version,
    /// Print the cwd project's orchestration accuracy report as one JSON line
    /// and exit. The window's board card execs this — the shell never links zo
    /// internals or re-derives the project state slug (P4 surface).
    OrchestrationAccuracy,
    Help,
}

pub struct Launch {
    /// Immutable spelling of explicit selection flags, before alias resolution.
    pub requested: super::channel::capabilities::Requested,
    pub action: Action,
    pub open: OpenOptions,
    pub render: RenderFlags,
    /// `--permission-mode` 가 명시됐는가 — 아니면 신뢰 게이트가 결정한다.
    pub permission_mode_explicit: bool,
    /// `--events-bind` 의 값. 없으면 `ZO_EVENTS_BIND` 가 결정한다
    /// ([`crate::ide::events::EventsConfig::from_launch`]). 둘 다 없는
    /// 대화형 TUI 는 앱 발견용 포트 0 채널을 자동으로 연다.
    pub events_bind: Option<String>,
    /// `--last-message` 의 목적지. 완성된 마지막 어시스턴트 답변 하나가
    /// 여기 앉는다 — 호출자가 출력 전체를 파싱하지 않고 답만 읽는 문이다.
    pub last_message: Option<PathBuf>,
    /// `--stdin-lines`: a pipe is a session of many lines, not one prompt.
    pub stdin_lines: bool,
    /// `--teammate <dir>`: the directory holding this child's `brief.json`,
    /// and where its `result.json` goes. `Some` means one turn and out.
    pub teammate: Option<PathBuf>,
    /// Bounded recurring execution of the headless frontend's first prompt.
    /// It deliberately carries only scheduling.
    pub headless_loop: Option<HeadlessLoop>,
    /// `--launch-contract <version>`, raw: the door of
    /// [`crate::launch_contract`].
    pub launch_contract: Option<String>,
    /// `--classifier-fallback <off|ask|auto>` (t-6747): the refusal ladder's
    /// switching mode for this process, over `smart.classifierFallback`. A
    /// window summons a zo worker with `auto` when it pinned no model —
    /// nobody answers a worker's questions — and `off` when it did (t-7153):
    /// a pinned model is a binding.
    pub classifier_fallback: Option<runtime::ClassifierFallback>,
    pub invocation: crate::automation::Invocation,
    pub prompt_file: Option<PathBuf>,
    pub worktree: Option<PathBuf>,
    pub review_target: Option<crate::review::Target>,
    /// `--settings <file>` (Claude Code's flag): one more settings document of
    /// the person's own, merged after every other, for each settings read
    /// this process makes. Read against the `--cwd` folder, canonical.
    pub settings_file: Option<PathBuf>,
    /// The [`RETIRED_FLAGS`] the command line gave, each once, for `main` to
    /// name on stderr.
    pub retired: Vec<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessLoop {
    pub trigger: HeadlessLoopTrigger,
    pub max_runs: Option<u32>,
    /// `--allow-writes`: the loop's turns use the session's own permission
    /// mode, as `/loop --allow-writes` does; without it they run read-only
    /// unless the session has Full Access (t-117004).
    pub allow_writes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadlessLoopTrigger {
    Every { raw: String, duration: Duration },
    Until { command: String },
}

#[allow(clippy::too_many_lines)] // 평평한 플래그 match — 한 arm 씩
pub fn parse(args: &[String]) -> Result<Launch, String> {
    let mut requested = super::channel::capabilities::Requested::default();
    let mut model = crate::DEFAULT_MODEL.to_string();
    let mut permission_mode: Option<PermissionMode> = None;
    let mut effort: Option<Effort> = None;
    let mut resume: Option<String> = None;
    let mut mcp_config: Option<PathBuf> = None;
    let mut settings_file: Option<PathBuf> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut no_spawn = false;
    let mut allowed_tools = None;
    let mut render = RenderFlags::default();
    let mut events_bind: Option<String> = None;
    let mut last_message: Option<PathBuf> = None;
    let mut stdin_lines = false;
    let mut teammate: Option<PathBuf> = None;
    let mut loop_trigger: Option<HeadlessLoopTrigger> = None;
    let mut loop_max: Option<u32> = None;
    let mut loop_allow_writes = false;
    let mut launch_contract: Option<String> = None;
    let mut classifier_fallback: Option<runtime::ClassifierFallback> = None;
    let mut invocation = crate::automation::Invocation::default();
    let mut prompt_words = Vec::new();
    let mut prompt_file = None;
    let mut schema_file: Option<PathBuf> = None;
    let mut roots = Vec::new();
    let mut worktree = None;
    let reviewing = args.first().is_some_and(|word| word == "review");
    let mut review_target = None;
    let mut action = Action::Repl;
    let mut retired = Vec::new();

    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        if let Some(&entry) = RETIRED_FLAGS.iter().find(|(name, _)| *name == flag) {
            if !retired.contains(&entry) {
                retired.push(entry);
            }
            index += 1;
            continue;
        }
        let value = |name: &str| -> Result<String, String> {
            args.get(index + 1)
                .filter(|value| !value.starts_with('-') || value.as_str() == "-")
                .cloned()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match flag {
            "review" if index == 0 => { index += 1; }
            "--uncommitted" | "--base" | "--commit" => {
                if !reviewing { return Err(format!("{flag} belongs to zo review")); }
                if review_target.is_some() { return Err("choose exactly one review target: --uncommitted, --base, or --commit".into()); }
                review_target = Some(match flag {
                    "--uncommitted" => crate::review::Target::Uncommitted,
                    "--base" => crate::review::Target::Base(value(flag)?),
                    _ => crate::review::Target::Commit(value(flag)?),
                });
                index += if flag == "--uncommitted" { 1 } else { 2 };
            }
            "--prompt-file" => {
                if prompt_file.is_some() { return Err("--prompt-file may only be supplied once".into()); }
                prompt_file = Some(PathBuf::from(value(flag)?)); index += 2;
            }
            "--output-schema" | "--json-schema" => {
                if schema_file.is_some() { return Err("choose one output schema file".into()); }
                schema_file = Some(PathBuf::from(value(flag)?)); index += 2;
            }
            "--max-turns" => {
                invocation.max_turns = Some(value(flag)?.parse::<usize>().ok().filter(|v| *v > 0).ok_or("--max-turns requires a positive integer")?); index += 2;
            }
            "--max-output-tokens" => {
                invocation.max_output_tokens = Some(value(flag)?.parse::<u32>().ok().filter(|v| *v > 0).ok_or("--max-output-tokens requires a positive integer")?); index += 2;
            }
            "--add-dir" => { roots.push(PathBuf::from(value(flag)?)); index += 2; }
            "--worktree" => {
                if worktree.is_some() { return Err("--worktree may only be supplied once".into()); }
                worktree = Some(PathBuf::from(value(flag)?)); index += 2;
            }
            "--" => { prompt_words.extend_from_slice(&args[index + 1..]); break; }
            "models" if index == 0 => {
                action = Action::Models { refresh: false };
                index += 1;
            }
            "commands" if index == 0 => {
                action = Action::Commands;
                index += 1;
            }
            "--refresh" => {
                let Action::Models { .. } = action else {
                    return Err("--refresh belongs to `zo models`".to_string());
                };
                action = Action::Models { refresh: true };
                index += 1;
            }
            "--model" | "-m" => {
                let raw = value("--model")?;
                model.clone_from(&raw);
                requested.model = Some(raw);
                index += 2;
            }
            "--permission-mode" => {
                let raw = value("--permission-mode")?;
                let label = normalize_permission_mode(&raw).ok_or_else(|| {
                    format!(
                        "unsupported permission mode '{raw}'. Use read-only, workspace-write, \
                         danger-full-access, default, acceptEdits, plan, or bypassPermissions."
                    )
                })?;
                permission_mode = Some(permission_mode_from_label(label));
                index += 2;
            }
            "--classifier-fallback" => {
                let raw = value("--classifier-fallback")?;
                classifier_fallback =
                    Some(runtime::ClassifierFallback::from_word(&raw).ok_or_else(|| {
                        let words = runtime::ClassifierFallback::ALL
                            .map(runtime::ClassifierFallback::word)
                            .join(", ");
                        format!("unsupported classifier fallback '{raw}'. Use {words}.")
                    })?);
                index += 2;
            }
            "--effort" | "-e" => {
                let raw = value("--effort")?;
                requested.effort = Some(raw.clone());
                effort = Some(
                    Effort::from_token(&raw)
                        .ok_or_else(|| format!("unsupported effort '{raw}'"))?,
                );
                index += 2;
            }
            "--resume" | "-r" => {
                if resume.is_some() || action == Action::Sessions { return Err("choose one --resume or --continue source".into()); }
                // Bare `--resume` (no value, or the next token is another flag)
                // asks for the list instead of restoring anything.
                if let Some(reference) = args.get(index + 1).filter(|next| !next.starts_with('-')) {
                    resume = Some(reference.clone());
                    index += 2;
                } else {
                    action = Action::Sessions;
                    index += 1;
                }
            }
            "--continue" | "-c" => {
                if resume.is_some() || action == Action::Sessions { return Err("choose one --resume or --continue source".into()); }
                resume = Some(runtime::session_control::LATEST_SESSION_REFERENCE.to_string());
                index += 1;
            }
            "--mcp-config" => {
                mcp_config = Some(PathBuf::from(value("--mcp-config")?));
                index += 2;
            }
            "--settings" => {
                if settings_file.is_some() { return Err("--settings is given once".into()); }
                settings_file = Some(PathBuf::from(value("--settings")?));
                index += 2;
            }
            "--cwd" => {
                cwd = Some(PathBuf::from(value("--cwd")?));
                index += 2;
            }
            "--events-bind" => {
                events_bind = Some(value("--events-bind")?);
                index += 2;
            }
            "--no-spawn" => {
                no_spawn = true;
                index += 1;
            }
            "--allowed-tools" => {
                allowed_tools = allowed_tool_names(&value("--allowed-tools")?)?;
                index += 2;
            }
            "--teammate" => {
                teammate = Some(PathBuf::from(value("--teammate")?));
                // A teammate does not start teammates. Forced here rather than
                // trusted to the parent's command line: the flag is what stops
                // a grandchild pane from being cut out of a pane, and a parent
                // that forgot it would be one `Agent` call away from a screen
                // nobody can read.
                no_spawn = true;
                index += 2;
            }
            "--resume-transcript" => {
                // A teammate re-cut to continue an earlier pane's conversation
                // (t-2513 §2.4). The transcript is a path, and the resume road
                // already reads one; the brief names the same file, and a
                // person reading the pane's argv sees it is a continuation.
                resume = Some(value("--resume-transcript")?);
                index += 2;
            }
            "--show-thinking" => {
                render.show_thinking = true;
                index += 1;
            }
            "--verbose-stderr" => {
                render.verbose_stderr = true;
                index += 1;
            }
            "--plain" | "-p" => {
                render.plain = true;
                index += 1;
            }
            "--json" => {
                // JSON 은 프로그램이 읽는다. 대화형 프런트가 켜지면 그 위에
                // 화면 제어 바이트가 섞이므로 여기서 함께 눕힌다 — 사용자가
                // 두 플래그의 관계를 외우게 하지 않는다.
                render.json = true;
                render.plain = true;
                index += 1;
            }
            "--stdin-lines" => {
                stdin_lines = true;
                index += 1;
            }
            "--last-message" => {
                let Some(path) = args.get(index + 1).filter(|path| !path.starts_with('-') || path.as_str() == "-") else {
                    return Err("--last-message needs a file path".to_string());
                };
                last_message = Some(PathBuf::from(path));
                index += 2;
            }
            "--loop-every" => {
                if loop_trigger.is_some() {
                    return Err("choose one of --loop-every and --loop-until".to_string());
                }
                let raw = value("--loop-every")?;
                let duration = parse_loop_duration(&raw)?;
                loop_trigger = Some(HeadlessLoopTrigger::Every { raw, duration });
                index += 2;
            }
            "--loop-until" => {
                if loop_trigger.is_some() {
                    return Err("choose one of --loop-every and --loop-until".to_string());
                }
                let command = value("--loop-until")?;
                if command.trim().is_empty() {
                    return Err("--loop-until requires a non-empty command".to_string());
                }
                loop_trigger = Some(HeadlessLoopTrigger::Until { command });
                index += 2;
            }
            "--loop-max" => {
                let raw = value("--loop-max")?;
                loop_max = Some(
                    raw.parse::<u32>()
                        .ok()
                        .filter(|runs| *runs > 0)
                        .ok_or_else(|| "--loop-max requires a positive integer".to_string())?,
                );
                index += 2;
            }
            "--allow-writes" => {
                loop_allow_writes = true;
                index += 1;
            }
            "--launch-contract" => {
                launch_contract = Some(value("--launch-contract")?);
                index += 2;
            }
            "--status" => {
                action = Action::Status;
                index += 1;
            }
            "--prompt-input" => {
                action = Action::PromptInput;
                index += 1;
            }
            "--version" | "-V" => {
                action = Action::Version;
                index += 1;
            }
            "--orchestration-accuracy" => {
                action = Action::OrchestrationAccuracy;
                index += 1;
            }
            "--help" | "-h" => {
                action = Action::Help;
                index += 1;
            }
            other if !other.starts_with('-') && action == Action::Repl => { prompt_words.push(other.to_string()); index += 1; }
            other => return Err(format!("unknown argument '{other}' (zo --help lists every flag)")),
        }
    }

    let cwd = match cwd {
        Some(cwd) => cwd,
        None => crate::current_cli_cwd().map_err(|error| error.to_string())?,
    };
    let cwd = if cwd.is_absolute() { cwd } else { std::env::current_dir().map_err(|e| e.to_string())?.join(cwd) };
    if !cwd.is_dir() { return Err(format!("--cwd {} is not a directory", cwd.display())); }
    let prompt_file = prompt_file.map(|path| if path == std::path::Path::new("-") || path.is_absolute() { path } else { cwd.join(path) });
    let last_message = last_message.map(|path| if path.is_absolute() { path } else { cwd.join(path) });
    // Read against the `--cwd` folder like every other file named here. A file
    // zo cannot read is refused, not read as an empty document: a session
    // must not open without the settings it was started with.
    let settings_file = settings_file
        .map(|path| {
            let path = if path.is_absolute() { path } else { cwd.join(path) };
            std::fs::canonicalize(&path)
                .ok()
                .filter(|file| file.is_file())
                .ok_or_else(|| format!("--settings file not found: {}", path.display()))
        })
        .transpose()?;
    if prompt_file.is_some() && !prompt_words.is_empty() { return Err("choose positional prompt text or --prompt-file".into()); }
    if !prompt_words.is_empty() {
        let prompt = prompt_words.join(" ");
        if prompt.trim().is_empty() { return Err("prompt cannot be empty".into()); }
        invocation.prompt = Some(prompt);
    }
    if reviewing {
        if review_target.is_none() { return Err("choose exactly one review target: --uncommitted, --base, or --commit".into()); }
        if permission_mode.is_some_and(|mode| mode != PermissionMode::ReadOnly) || resume.is_some() || worktree.is_some() || prompt_file.is_some() || invocation.prompt.is_some() || teammate.is_some() || loop_trigger.is_some() || action != Action::Repl || allowed_tools.is_some() {
            return Err("review requires a fresh read-only session; incompatible prompt, resume, tools, mode, worktree, or action".into());
        }
        permission_mode = Some(PermissionMode::ReadOnly);
        no_spawn = true;
        // Only read tools and the existing inspected shell. No MCP/plugin tools
        // whose effects are unknown and no mode-changing slash session.
        allowed_tools = allowed_tool_names("Read,Glob,Grep,Bash")?;
        invocation.review = true;
        render.plain = true;
    }
    if teammate.is_some() && (invocation.prompt.is_some() || prompt_file.is_some() || schema_file.is_some() || invocation.max_turns.is_some() || invocation.max_output_tokens.is_some() || !roots.is_empty() || worktree.is_some()) {
        return Err("automation options cannot override a teammate brief".into());
    }
    if action != Action::Repl && (invocation.prompt.is_some() || prompt_file.is_some() || schema_file.is_some() || !roots.is_empty() || worktree.is_some() || invocation.max_turns.is_some() || invocation.max_output_tokens.is_some()) {
        return Err("automation options require a session invocation".into());
    }
    invocation.additional_roots = crate::automation::canonical_roots(&cwd, &roots)?;
    if let Some(file) = schema_file {
        if last_message.is_none() { return Err("--output-schema requires --last-message <file> for the validated final JSON".into()); }
        invocation.schema = Some(std::sync::Arc::new(crate::automation::OutputSchema::load(&if file.is_absolute() { file } else { cwd.join(file) })?));
        render.plain = true;
    }
    let permission_mode_explicit = permission_mode.is_some();
    if loop_max.is_some() && loop_trigger.is_none() {
        return Err("--loop-max requires --loop-every or --loop-until".to_string());
    }
    if loop_allow_writes && loop_trigger.is_none() {
        return Err("--allow-writes requires --loop-every or --loop-until".to_string());
    }
    if loop_trigger.is_some() && action != Action::Repl {
        return Err("headless loop flags only apply to a prompt run".to_string());
    }
    if loop_trigger.is_some() && teammate.is_some() {
        return Err("headless loop flags cannot be combined with --teammate".to_string());
    }
    let headless_loop = loop_trigger.map(|trigger| HeadlessLoop {
        trigger,
        max_runs: loop_max,
        allow_writes: loop_allow_writes,
    });
    Ok(Launch {
        requested,
        action,
        open: OpenOptions {
            person_model_pin: None,
            cwd,
            model,
            permission_mode: permission_mode.unwrap_or(PermissionMode::ReadOnly),
            named_permission_mode: permission_mode,
            allowed_tools,
            disable_spawn_family: no_spawn,
            resume,
            mcp_config,
            effort,
            // The parser sees only the flag. Whether a terminal is actually
            // attached is main's to decide, and it overwrites this before the
            // session opens.
            headless: render.plain,
            // Only an accepted launch contract turns this on (main.rs).
            exact_selection: false,
            teammate_harness: None,
            parent_registry: None,
            remote_mcp: None,
        },
        render,
        permission_mode_explicit,
        events_bind,
        last_message,
        stdin_lines,
        teammate,
        headless_loop,
        launch_contract,
        classifier_fallback,
        invocation,
        prompt_file,
        worktree,
        review_target,
        settings_file,
        retired,
    })
}

/// The tools that left zo, as the lists saved before spell them.
const REMOVED_TOOLS: [&str; 34] = [
    "Audit",
    "Council",
    "CronRunDue",
    "DebugHypothesis",
    "EnterPlanMode",
    "file_outline",
    "find_references",
    "find_symbol",
    "impact",
    "InstrumentLog",
    "LSP",
    "Monitor",
    "RunTaskPacket",
    "skill_load",
    "SyntheticOutput",
    "TaskCreate",
    "TaskGet",
    "TaskUpdate",
    "TeamCreate",
    "TeamDelete",
    "TeamInboxAck",
    "TeamInboxChannels",
    "TeamInboxJoin",
    "TeamInboxLeave",
    "TeamInboxPost",
    "TeamInboxUnread",
    "WorkerCreate",
    "WorkerGet",
    "WorkerObserve",
    "WorkerResolveTrust",
    "WorkerAwaitReady",
    "WorkerSendPrompt",
    "WorkerRestart",
    "WorkerTerminate",
];

/// `--allowed-tools`: the builtin names as the registry spells them (its own
/// normalizer, so `computer` is `Computer` and a typo is refused here rather
/// than leaving a session with no tools), and MCP names as written — those
/// servers are not running yet to ask. The window reopens a conversation with
/// the list it was opened under: a tool zo no longer has is left out of it.
fn allowed_tool_names(raw: &str) -> Result<Option<crate::AllowedToolSet>, String> {
    let (mcp, builtin): (Vec<&str>, Vec<&str>) = raw
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|name| !name.is_empty() && !REMOVED_TOOLS.iter().any(|gone| gone.eq_ignore_ascii_case(name)))
        .partition(|name| name.starts_with("mcp__"));
    if mcp.is_empty() && builtin.is_empty() {
        return Err("--allowed-tools needs at least one tool name".to_string());
    }
    let mut allowed = tools::GlobalToolRegistry::builtin()
        .normalize_allowed_tools(&[builtin.join(",")])
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    allowed.extend(mcp.into_iter().map(str::to_string));
    Ok(Some(allowed))
}

fn parse_loop_duration(raw: &str) -> Result<Duration, String> {
    let input = format!("/loop every {raw} headless-loop-prompt");
    match commands::SlashCommand::parse(&input).map_err(|error| error.to_string())? {
        Some(commands::SlashCommand::Loop {
            command: commands::LoopCommand::StartInterval { every, .. },
        }) => Ok(every.duration),
        _ => Err(format!("invalid --loop-every duration '{raw}'")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bare_resume_lists_sessions_and_a_value_restores_one() {
        let bare = super::parse(&["--resume".to_string()]).expect("parse");
        assert_eq!(bare.action, super::Action::Sessions);
        assert!(bare.open.resume.is_none());
        let with_flag = super::parse(&["--resume".to_string(), "--plain".to_string()]).expect("parse");
        assert_eq!(with_flag.action, super::Action::Sessions);
        let restoring = super::parse(&["--resume".to_string(), "abc".to_string()]).expect("parse");
        assert_eq!(restoring.action, super::Action::Repl);
        assert_eq!(restoring.open.resume.as_deref(), Some("abc"));
    }

    /// `--settings <file>` names one more of the person's own settings
    /// documents (152): read against the `--cwd` folder like every file named
    /// on the command line, refused where it is not a file, given once.
    #[test]
    fn settings_names_a_file_of_the_persons_read_against_the_cwd_folder() {
        let folder = tempfile::tempdir().expect("a folder");
        let file = folder.path().join("extra-settings.json");
        std::fs::write(&file, "{}").expect("a settings file");
        let canonical = std::fs::canonicalize(&file).expect("canonical");
        let cwd = folder.path().to_str().expect("utf8").to_string();
        let named = |list: &[&str]| super::parse(&list.iter().map(|word| (*word).to_string()).collect::<Vec<_>>());

        let launch = named(&["--settings", file.to_str().expect("utf8")]).expect("parse");
        assert_eq!(launch.settings_file.as_deref(), Some(canonical.as_path()));
        let relative = named(&["--cwd", &cwd, "--settings", "extra-settings.json"]).expect("parse");
        assert_eq!(relative.settings_file.as_deref(), Some(canonical.as_path()), "read against --cwd");
        assert!(named(&[]).expect("parse").settings_file.is_none());

        let refused = named(&["--cwd", &cwd, "--settings", "nowhere.json"]).map(|_| ()).expect_err("refused");
        assert!(refused.contains("--settings file not found"), "{refused}");
        assert!(named(&["--settings", &cwd]).is_err(), "a folder is not a settings file");
        assert!(named(&["--settings"]).is_err());
        let path = file.to_str().expect("utf8");
        assert!(named(&["--settings", path, "--settings", path]).is_err());
    }

    /// A teammate pane is one turn under a brief, and it cannot start
    /// teammates of its own.
    #[test]
    fn a_teammate_names_its_brief_and_can_never_start_a_grandchild() {
        let launch = super::parse(&[
            "--teammate".to_string(),
            "/tmp/zo-agents/agent-1".to_string(),
        ])
        .expect("parse");
        assert_eq!(
            launch.teammate.as_deref(),
            Some(std::path::Path::new("/tmp/zo-agents/agent-1"))
        );
        assert!(
            launch.open.disable_spawn_family,
            "a teammate that can spawn cuts a pane out of a pane"
        );
        assert_eq!(launch.action, super::Action::Repl);
        // An ordinary run is untouched.
        let ordinary = super::parse(&[]).expect("parse");
        assert!(ordinary.teammate.is_none());
        assert!(!ordinary.open.disable_spawn_family);
        // And the flag needs its directory.
        assert!(super::parse(&["--teammate".to_string()]).is_err());
    }

    use super::{parse, Action};
    use crate::effort::Effort;
    use runtime::PermissionMode;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    /// 기본은 제 도구를 다 들고 시작한다. 하위 에이전트는 읽은 것을 제 문맥에
    /// 두고 결론만 돌려주므로, 긴 세션에서 **문맥을 아끼는** 쪽이 기본이라야 한다.
    /// `--json` is for a program, so it cannot leave the interactive front-end
    /// armed — the screen control bytes would sit on top of the stream. The
    /// parser lays `--plain` down with it so nobody has to know the pairing.
    #[test]
    fn json_lays_the_interactive_front_end_down_with_it() {
        let launch = super::parse(&["--json".to_string()]).expect("parse");
        assert!(launch.render.json, "the flag is read");
        assert!(
            launch.render.plain,
            "--json must imply --plain, or a tty run paints over the contract"
        );
        assert!(launch.open.headless, "and the session opens headless");
    }

    /// `--last-message` without a path is a mistake worth naming, not a silent
    /// no-op: the caller is going to read that file.
    #[test]
    fn last_message_needs_its_path() {
        let Err(error) = super::parse(&["--last-message".to_string()]) else {
            panic!("a path-less --last-message must fail");
        };
        assert!(error.contains("--last-message needs a file path"), "{error}");

        // An absolute path in this OS's own shape: `/tmp/...` has no drive on
        // Windows, so it is not absolute there and would be joined to the cwd.
        let answer = std::env::temp_dir().join("answer.txt");
        let launch = super::parse(&["--last-message".to_string(), answer.display().to_string()])
            .expect("parse");
        assert_eq!(launch.last_message.as_deref(), Some(answer.as_path()));
    }

    /// The two are independent — a prose run may still want the answer in a
    /// file, and a JSON run may not need one.
    #[test]
    fn last_message_and_json_are_independent() {
        let json_only = super::parse(&["--json".to_string()]).expect("parse");
        assert!(json_only.last_message.is_none());
        let file_only =
            super::parse(&["--last-message".to_string(), "/tmp/a".to_string()]).expect("parse");
        assert!(!file_only.render.json);
    }

    #[test]
    fn headless_loop_flags_share_the_slash_duration_grammar() {
        let launch = parse(&args(&[
            "-p",
            "--loop-every",
            "1m30s",
            "--loop-max",
            "2",
        ]))
        .expect("parse");
        assert!(launch.render.plain);
        let loop_spec = launch.headless_loop.expect("headless loop");
        assert_eq!(loop_spec.max_runs, Some(2));
        assert!(matches!(
            loop_spec.trigger,
            super::HeadlessLoopTrigger::Every { duration, .. }
                if duration == std::time::Duration::from_secs(90)
        ));

        assert!(parse(&args(&["--loop-max", "2"])).is_err());
        assert!(parse(&args(&[
            "--loop-every",
            "1s",
            "--loop-until",
            "true",
        ]))
        .is_err());
    }

    /// `--allow-writes` is a headless loop's opt-in into the session's own
    /// mode — the same flag a held run's refusal tells the person to restart
    /// with — and it means nothing without a loop (t-117004).
    #[test]
    fn a_headless_loop_takes_allow_writes_and_nothing_else_does() {
        let launch = parse(&args(&["-p", "--loop-every", "1s", "--allow-writes"])).expect("parse");
        assert!(launch.headless_loop.expect("headless loop").allow_writes);
        let launch = parse(&args(&["-p", "--loop-until", "true"])).expect("parse");
        assert!(!launch.headless_loop.expect("headless loop").allow_writes);
        assert!(parse(&args(&["-p", "--allow-writes"])).is_err());
    }

    #[test]
    fn defaults_are_a_plain_repl_that_can_spawn() {
        let launch = parse(&args(&[])).expect("parse");
        assert_eq!(launch.action, Action::Repl);
        assert!(!launch.open.disable_spawn_family);
        assert!(!launch.permission_mode_explicit);
        assert!(!launch.render.verbose_stderr);
        assert!(launch.open.resume.is_none());
    }

    #[test]
    fn unspecified_permission_mode_defaults_to_read_only() {
        let launch = parse(&args(&[])).expect("parse");
        assert_eq!(launch.open.permission_mode, PermissionMode::ReadOnly);
        assert!(!launch.permission_mode_explicit);
        let full = parse(&args(&["--permission-mode", "danger-full-access"])).expect("parse");
        assert_eq!(full.open.permission_mode, PermissionMode::DangerFullAccess);
        assert!(full.permission_mode_explicit);
    }

    /// The refusal ladder's switching mode is a closed word, over the setting
    /// for this process (t-6747); a word nobody defined is refused at launch.
    #[test]
    fn the_classifier_fallback_flag_is_a_closed_word() {
        assert_eq!(parse(&args(&[])).expect("parse").classifier_fallback, None);
        for mode in runtime::ClassifierFallback::ALL {
            let launch = parse(&args(&["--classifier-fallback", mode.word()])).expect("parse");
            assert_eq!(launch.classifier_fallback, Some(mode));
        }
        let refused = parse(&args(&["--classifier-fallback", "sometimes"]))
            .err()
            .expect("an unknown word is refused");
        assert!(refused.contains("off, ask, auto"), "{refused}");
        assert!(super::USAGE.contains("--classifier-fallback"));
    }

    #[test]
    fn flags_land_in_open_options() {
        let launch = parse(&args(&[
            "--permission-mode",
            "bypassPermissions",
            "--effort",
            "max",
            "--continue",
            "--no-spawn",
            "--verbose-stderr",
            "--status",
        ]))
        .expect("parse");
        assert_eq!(launch.action, Action::Status);
        assert_eq!(launch.open.permission_mode, PermissionMode::DangerFullAccess);
        assert!(launch.permission_mode_explicit);
        assert_eq!(launch.open.effort, Some(Effort::Max));
        assert_eq!(launch.open.resume.as_deref(), Some("latest"));
        assert!(launch.open.disable_spawn_family);
        assert!(launch.render.verbose_stderr);
    }

    /// `--render-markdown` is retired: a pipe that still passes it runs on,
    /// and `main` is handed it once however often it is given, with the line
    /// that says what zo does instead.
    #[test]
    fn a_retired_flag_is_handed_to_main_once_with_its_notice() {
        let launch = parse(&args(&["--render-markdown", "-p", "--render-markdown"])).expect("parse");
        assert!(launch.render.plain);
        assert_eq!(launch.retired.len(), 1);
        assert_eq!(
            super::retired_notice(launch.retired[0]),
            "[zo] --render-markdown was removed; the answer prints as plain text"
        );
        assert!(parse(&args(&[])).expect("parse").retired.is_empty());
    }

    /// A bench that hands zo one tool needs zo to hold to it: the list is the
    /// registry's spelling, a typo is refused at launch, MCP names pass as
    /// written, and no flag means every tool as before.
    #[test]
    fn allowed_tools_are_the_registrys_names_or_refused() {
        let launch = parse(&args(&["--allowed-tools", "computer, Computer"])).expect("parse");
        assert_eq!(
            launch.open.allowed_tools,
            Some(["Computer".to_string()].into_iter().collect())
        );
        let launch = parse(&args(&["--allowed-tools", "Computer,mcp__ctx7__query"])).expect("parse");
        assert_eq!(
            launch.open.allowed_tools,
            Some(
                ["Computer".to_string(), "mcp__ctx7__query".to_string()]
                    .into_iter()
                    .collect()
            )
        );
        let Err(typo) = parse(&args(&["--allowed-tools", "Computr"])) else {
            panic!("a name the registry does not know is refused");
        };
        assert!(typo.contains("Computr"), "{typo}");
        // A list saved before a tool left zo opens with the rest of it.
        let saved = "read_file,Monitor,LSP,file_outline,find_references,find_symbol,impact";
        let reopened = parse(&args(&["--allowed-tools", saved])).expect("parse");
        assert_eq!(
            reopened.open.allowed_tools,
            Some(["read_file".to_string()].into_iter().collect())
        );
        assert!(parse(&args(&["--allowed-tools", "Monitor"])).is_err(), "never a session with no tools");
        assert!(parse(&args(&["--allowed-tools", " , "])).is_err());
        assert!(parse(&args(&["--allowed-tools"])).is_err());
        assert_eq!(parse(&args(&[])).expect("parse").open.allowed_tools, None);
    }

    /// Every long flag the parser accepts must appear in `USAGE`.
    ///
    /// `--doctor` was missing, then `--continue` turned out to be missing the
    /// same way — a flag can be added to the match arm and simply forgotten in
    /// the help text, and nothing said so. The parser is the authority here, so
    /// read the arms out of the source and hold the text to them.
    ///
    /// A retired flag (`RETIRED_FLAGS`) is the one exception, and it is held
    /// the other way: the parser still takes it, and the help must not
    /// offer it.
    #[test]
    fn every_parsed_flag_is_documented_in_usage() {
        for &(flag, _) in super::RETIRED_FLAGS {
            assert!(!super::USAGE.contains(flag), "{flag} is retired but USAGE still offers it");
            assert!(parse(&args(&[flag])).is_ok(), "{flag} is retired but the parser refuses it");
        }
        // The match arms are the parser's own list; a new flag joins it by
        // construction, which is exactly why it is the authority.
        let source = include_str!("args.rs");
        let mut undocumented = Vec::new();
        for line in source.lines() {
            let trimmed = line.trim();
            let Some(arms) = trimmed.strip_suffix(" => {") else {
                continue;
            };
            for arm in arms.split('|') {
                let flag = arm.trim().trim_matches('"');
                if !flag.starts_with("--") {
                    continue;
                }
                if !super::USAGE.contains(flag) {
                    undocumented.push(flag.to_string());
                }
            }
        }
        assert!(
            undocumented.is_empty(),
            "parsed but absent from USAGE: {undocumented:?}"
        );
    }

    /// A wrong option is said in one line. The whole help came with it, 134
    /// lines that pushed the one that mattered off the screen.
    #[test]
    fn a_wrong_option_is_said_in_one_line() {
        for wrong in [&["--bogus"][..], &["--last-message", "--json"], &["--allowed-tools", ","]] {
            let said = parse(&args(wrong)).map(|_| ()).expect_err("refused");
            assert!(said.contains(wrong[0]) && said.lines().count() == 1, "{said}");
        }
    }

    #[test]
    fn unknown_flag_and_missing_value_are_errors() {
        assert!(parse(&args(&["--bogus"])).is_err());
        assert!(parse(&args(&["--model"])).is_err());
        assert!(parse(&args(&["--effort", "turbo"])).is_err());
        assert!(parse(&args(&["--events-bind"])).is_err());
    }

    #[test]
    fn the_parser_records_only_an_explicit_events_bind_override() {
        assert!(parse(&args(&[])).expect("parse").events_bind.is_none());
        let asked = parse(&args(&["--events-bind", "127.0.0.1:0"])).expect("parse");
        assert_eq!(asked.events_bind.as_deref(), Some("127.0.0.1:0"));
        // 주소의 유효성은 파서가 아니라 채널이 판정한다
        // (`ide::channel::auth::resolve_loopback_bind`) — 루프백 강제까지
        // 파서에 두면 같은 규칙이 두 곳에 살게 된다.
        assert_eq!(
            parse(&args(&["--events-bind", "0.0.0.0:1"]))
                .expect("parse")
                .events_bind
                .as_deref(),
            Some("0.0.0.0:1")
        );
    }
}
