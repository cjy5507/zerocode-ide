use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::{ConfigError, ConfigLoader, RuntimeConfig};
use crate::sandbox::{
    current_sandbox_unavailability, powershell_program, powershell_sandbox_refusal,
    resolve_sandbox_status, FilesystemIsolationMode, SandboxStatus,
};
use crate::git_snapshot::read_git_root;
use zerocode_core::jev::{JevMode, SKILLS};

pub mod output_style;
mod ablation;
mod sections;

pub use sections::{delegation_first_line, DELEGATION_HEADING};
use sections::{
    get_actions_section, get_clarification_section, get_context_trust_label_section,
    get_default_coding_harness_section, get_delegation_section, get_grounding_in_code_section,
    get_memory_protocol_section, get_responding_section, get_response_style_contract_section,
    get_finish_rule_section, get_simple_doing_tasks_section, get_simple_intro_section,
    get_simple_system_section, get_skills_and_docs_section, get_solo_delegation_section,
    get_turn_discipline_section,
    render_config_section, render_memory_index, render_second_brain_section, CLARIFICATION_HEADING,
    TASK_WORK_HEADING,
};

/// Whether a built prompt teaches `AskUserQuestion` — the section that follows
/// that tool ([`PromptToolReach`]). A reopened session sends the prompt it
/// stored, so the tools it is given follow what that prompt was built to teach.
#[must_use]
pub fn teaches_clarifying_questions(sections: &[String]) -> bool {
    sections
        .iter()
        .any(|section| section.starts_with(CLARIFICATION_HEADING))
}

/// Which interaction surface the prompt is built for. The behavioral contract
/// is identical across models; only the turn-ending discipline varies —
/// interactive sessions may hand a genuine decision back to the user, an
/// autonomous surface (headless one-shot) must not ask mid-task questions,
/// and sub-agents carry their own completion contract in the agent profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PromptMode {
    /// A human is present at the terminal (REPL/TUI sessions).
    #[default]
    Interactive,
    /// Nobody can answer mid-task (headless `-p` one-shots, CI runs).
    Autonomous,
    /// Delegated sub-agents and informational surfaces.
    Subagent,
}

/// Errors raised while assembling the final system prompt.
#[derive(Debug)]
pub enum PromptBuildError {
    Io(std::io::Error),
    Config(ConfigError),
}

impl std::fmt::Display for PromptBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Config(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for PromptBuildError {}

impl From<std::io::Error> for PromptBuildError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<ConfigError> for PromptBuildError {
    fn from(value: ConfigError) -> Self {
        Self::Config(value)
    }
}

/// Marker separating static prompt scaffolding from dynamic runtime context.
pub const SYSTEM_PROMPT_DYNAMIC_BOUNDARY: &str = "__SYSTEM_PROMPT_DYNAMIC_BOUNDARY__";
/// Human-readable model-family label used when a prompt is built without a
/// bound model (diagnostic surfaces, harnesses that have not picked a model
/// yet). Resolved from the provider catalog's Opus family head on every call —
/// never a hardcoded release id — so bumping the catalog moves this with it.
///
/// Prompts built *with* a model must not use this: they render that model's
/// own label via [`SystemPromptBuilder::with_model`], so a Fable/GPT/Gemini
/// session is never told it is an Opus.
#[must_use]
pub fn frontier_model_name() -> String {
    api::latest_anthropic_family_model(api::ANTHROPIC_OPUS_MODEL_ALIAS)
        .and_then(crate::model_catalog::model_family_label)
        .unwrap_or_else(|| "Claude".to_string())
}
/// One instruction file's share of the prompt, and every file's together.
///
/// These are the workspace's own rules, and a rule past the cut is a rule the
/// model was never shown: at 4,000 characters this repository's own 5,650-byte
/// `AGENTS.md` lost its last third. The numbers follow what the other agent
/// CLIs read whole — Codex stops at 32 KiB, Claude Code warns from 40,000
/// characters — and the text sits in the cached system prefix, so a turn pays
/// a twentieth of it.
const MAX_INSTRUCTION_FILE_CHARS: usize = 32_000;
const MAX_TOTAL_INSTRUCTION_CHARS: usize = 48_000;
const MAX_SKILL_INDEX_ENTRIES: usize = 32;
/// The skill index's share of the fixed harness (r15 §2.2, made the release
/// contract in r49): 900 tokens in the repo's `chars / 4 + 1` estimate. The
/// bucket table in `zo_ide::prompt_input` reads this constant, so the renderer
/// and the gate ask one number. Entries past it fold into one line that says
/// how many were left out — the `Skill` tool loads any installed skill by
/// name, so nothing becomes unreachable, and a machine that installs more
/// skills pays the same on every request (2026-09-10: seventeen `~/.zo/skills`
/// read 922/900 before this).
pub const SKILL_INDEX_BUDGET_TOKENS: usize = 900;
/// How the prompt presents the installed skills. Both lists use the same token
/// budget. The tools variant uses shorter descriptions and explains how to search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillsIndexRoad {
    /// Render the index, as every request has always done.
    #[default]
    Index,
    /// Show short trigger summaries and offer ranked lookup.
    Tools,
}

impl SkillsIndexRoad {
    /// The road for a catalog of `skills`, given what the person set the
    /// skill seat to and whether that seat's own evidence has raised it.
    ///
    /// Two things send a turn down the tool road, and they are different
    /// kinds of reason:
    ///
    /// 1. **The seat acts.** A person wrote `on`, or wrote `auto` and the
    ///    seat's ledger has since earned it ([`JevMode::applies_with`]). That
    ///    is a decision about this machine's skills, and it holds whatever
    ///    the catalog's size.
    /// 2. **The index no longer fits.** Short trigger summaries leave more
    ///    names visible. Search can rank candidates even when their summaries
    ///    did not fit, including when the judgment service is off.
    #[must_use]
    pub fn decide(mode: JevMode, raised: bool, skills: &[SkillIndexEntry]) -> Self {
        if mode.applies_with(raised) || index_overflows(skills) {
            Self::Tools
        } else {
            Self::Index
        }
    }
}

/// Prompt-only cap for one skill's trigger summary. The full frontmatter value
/// remains on [`SkillIndexEntry`] for deterministic routing; only the cached
/// catalog shown on every request is compacted.
const MAX_SKILL_DESCRIPTION_CHARS: usize = 240;
/// Cap on the `git status` snapshot embedded in the system prompt. A large
/// monorepo, or a branch with thousands of untracked/modified paths, can emit a
/// `git status --short` of tens of thousands of lines. Embedding it verbatim on
/// **every** turn balloons the request — worst case a near-1M-token prefill that
/// the provider rejects with `overloaded_error` (the "다른 폴더에서 hi만 쳐도
/// Overloaded" report). The model can always run `git status` itself for the
/// full list, so a bounded preview is sufficient.
const MAX_GIT_STATUS_LINES: usize = 80;
const MAX_GIT_STATUS_CHARS: usize = 4_000;

/// Contents of an instruction file included in prompt construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    pub path: PathBuf,
    pub content: String,
    pub globs: Vec<String>,
    pub always_apply: bool,
}

impl ContextFile {
    fn new(path: PathBuf, content: String) -> Self {
        Self {
            path,
            content,
            globs: Vec::new(),
            always_apply: true,
        }
    }

    fn instruction(path: PathBuf, content: &str) -> Self {
        let (frontmatter, body) = parse_frontmatter(content).map_or_else(
            || (Vec::new(), content.trim().to_string()),
            |(fields, body)| (fields, body.trim().to_string()),
        );
        let globs = parse_globs(&frontmatter);
        let always_apply = parse_always_apply(&frontmatter).unwrap_or(globs.is_empty());
        Self {
            path,
            content: body,
            globs,
            always_apply,
        }
    }

    fn is_always_instruction(&self) -> bool {
        self.always_apply || self.globs.is_empty()
    }
}

/// How a skill may be invoked when its triggers match a turn. Mirrors the
/// Claude Code "control who invokes a skill" idea: `Manual` is recommended only
/// on an explicit mention, `Suggest` (default) is nudged whenever triggers
/// match, and `Auto` is the strongest nudge. The recommendation is always
/// advisory — it never force-loads a skill body — so even `Auto` only asks the
/// model to call the `Skill` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillInvocationMode {
    /// Recommend only when the user names the skill explicitly.
    Manual,
    /// Recommend whenever triggers match (default).
    #[default]
    Suggest,
    /// Strongest recommendation when triggers match.
    Auto,
}

impl SkillInvocationMode {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "manual" => Some(Self::Manual),
            "suggest" => Some(Self::Suggest),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// Optional Codex-style implicit-invocation metadata parsed from a skill's
/// frontmatter. All fields default to empty, so a skill without trigger
/// metadata is simply never auto-recommended (it stays listed in the prompt's
/// `# Available skills` index exactly as before).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillTriggers {
    pub keywords: Vec<String>,
    pub paths: Vec<String>,
    pub excludes: Vec<String>,
}

impl SkillTriggers {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keywords.is_empty() && self.paths.is_empty() && self.excludes.is_empty()
    }
}

/// Compact metadata for a project-local skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillIndexEntry {
    pub name: String,
    pub description: Option<String>,
    pub path: PathBuf,
    /// Implicit-invocation mode (default [`SkillInvocationMode::Suggest`]).
    pub invocation_mode: SkillInvocationMode,
    /// Trigger metadata for keyword/path matching. Empty for legacy skills.
    pub triggers: SkillTriggers,
}

impl SkillIndexEntry {
    /// Convenience constructor for callers (and tests) that only care about the
    /// prompt-index fields; trigger/invocation metadata default to empty.
    #[must_use]
    pub fn new(name: String, description: Option<String>, path: PathBuf) -> Self {
        Self {
            name,
            description,
            path,
            invocation_mode: SkillInvocationMode::default(),
            triggers: SkillTriggers::default(),
        }
    }
}

/// Project-local context injected into the rendered system prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectContext {
    pub cwd: PathBuf,
    pub project_root: Option<PathBuf>,
    pub current_date: String,
    pub git_status: Option<String>,
    pub git_diff: Option<String>,
    pub instruction_files: Vec<ContextFile>,
    /// Global per-project `memory/MEMORY.md` index for `cwd`, if any.
    /// Only the compact index is carried into the prompt — full entries stay
    /// on disk and the model reads them on demand, keeping token cost low.
    pub memory_index: Option<ContextFile>,
    /// Skills discovered from Zo roots plus enabled local Claude Code/Codex
    /// user and plugin catalogs.
    /// Only frontmatter metadata is carried; the skill body is loaded on demand.
    pub skills_index: Vec<SkillIndexEntry>,
    /// Whether this turn is shown the index or told about the tools that
    /// replace it ([`SkillsIndexRoad`]).
    ///
    /// Decided once, when the context is discovered, and not per request: a
    /// prompt prefix that changed road mid-session would break the cache it
    /// exists to keep, and a person who moves the switch is one restart away
    /// from the road they chose.
    pub skills_index_road: SkillsIndexRoad,
}

impl ProjectContext {
    pub fn discover(
        cwd: impl Into<PathBuf>,
        current_date: impl Into<String>,
    ) -> std::io::Result<Self> {
        let cwd = cwd.into();
        let instruction_started = std::time::Instant::now();
        let instruction_files = discover_instruction_files(&cwd);
        log_prompt_boot_component("prompt/instructions", instruction_started);
        let memory_started = std::time::Instant::now();
        let memory_index = discover_memory_index(&cwd);
        log_prompt_boot_component("prompt/memory-index", memory_started);
        let skills_started = std::time::Instant::now();
        let skills_index = discover_skills_index(&cwd);
        let skills_index_road = discover_skills_index_road(&cwd, &skills_index);
        log_prompt_boot_component("prompt/skills-index", skills_started);
        Ok(Self {
            cwd,
            project_root: None,
            current_date: current_date.into(),
            git_status: None,
            git_diff: None,
            instruction_files,
            memory_index,
            skills_index,
            skills_index_road,
        })
    }

    /// The context a SUB-AGENT's prompt is built from: the same local walk
    /// as [`Self::discover`] plus the project root, and no `git status`
    /// snapshot (t-2902).
    ///
    /// The snapshot is one `git` subprocess — 15–28 ms on macOS's `/usr/bin/git`
    /// shim — and every `Agent` call paid it between the parent's tool call and
    /// the child's first provider request, for a status that is stale by the
    /// time the child runs its first command and that the child can read for
    /// itself in one `git status`. Claude Code's spawn reaches the child's first
    /// request in 14 ms; nothing that forks a process fits in that. The root
    /// stays: instruction files and skill roots are discovered against it, and
    /// [`crate::git_snapshot::read_git_root`] answers it without a process once
    /// the session's own boot has asked.
    pub fn discover_for_subagent(
        cwd: impl Into<PathBuf>,
        current_date: impl Into<String>,
    ) -> std::io::Result<Self> {
        let cwd = cwd.into();
        let mut context = Self::discover(cwd.clone(), current_date)?;
        context.project_root = read_git_root(&cwd);
        Ok(context)
    }

    pub fn discover_with_git(
        cwd: impl Into<PathBuf>,
        current_date: impl Into<String>,
    ) -> std::io::Result<Self> {
        // Two independent bodies of work, so they run at the same time.
        //
        // Each git fact is a separate `git` subprocess whose fork+exec latency
        // dominates, and those were already gathered concurrently — but they
        // started only *after* [`Self::discover`] had finished walking the
        // filesystem for instructions, memory and skills. Neither reads what
        // the other writes, so the wait was serial for no reason: measured
        // (`ZO_PROFILE_BOOT=1 zo --status`) 34.0ms of local scanning followed
        // by 40.8ms of git, 74.8ms of the 76.9ms the whole prompt cost.
        //
        // Spawning the git side first makes the two overlap, so the cost is the
        // slower one instead of the sum.
        //
        // The full working-tree diff is intentionally NOT gathered: it never
        // reaches the system prompt (`render_project_context` omits it; the
        // model runs `git diff` on demand), so spawning it would be pure
        // startup tax.
        let cwd = cwd.into();
        let git_cwd = cwd.clone();
        let overlapped = std::time::Instant::now();
        let (context, root, status) = std::thread::scope(|scope| {
            let root = scope.spawn(|| read_git_root(&git_cwd));
            let status = scope.spawn(|| read_git_status(&git_cwd));
            // The local walk runs on this thread while those two are in flight.
            let context = Self::discover(cwd.clone(), current_date);
            (
                context,
                root.join().ok().flatten(),
                status.join().ok().flatten(),
            )
        });
        // The components logged inside now sum to MORE than this total. That is
        // the overlap, and it is the point.
        log_prompt_boot_component("prompt/scan+git", overlapped);
        let mut context = context?;
        context.project_root = root;
        context.git_status = status;
        Ok(context)
    }
}

fn log_prompt_boot_component(label: &str, started: std::time::Instant) {
    if std::env::var_os("ZO_PROFILE_BOOT").is_some() {
        eprintln!(
            "[BOOT-COMPONENT] {label}={}us",
            started.elapsed().as_micros()
        );
    }
}

/// The tools each tool-teaching static section is about. A section is sent only
/// to a session that reaches one of its tools ([`PromptToolReach`]); the
/// delegation section's tools are `core_types::tool_names::delegation_tools()`.
/// The skill tools also decide the Response Style Contract's bullet that sends
/// the model to `Skill` before it writes a page, and the `# Available skills`
/// listing behind the boundary.
const CLARIFICATION_TOOLS: &[&str] = &["AskUserQuestion"];
const SKILL_TOOLS: &[&str] = &["Skill", "skill_load", "skill_search"];
const MEMORY_TOOLS: &[&str] = &["MemoryWrite"];
/// The shell tool besides bash whose own fate the environment section's
/// sandbox line names ([`SystemPromptBuilder::sandbox_line`]) — the deferred
/// `PowerShell`, named only to a session that reaches it.
const POWERSHELL_TOOLS: &[&str] = &["PowerShell"];

/// Which of the tools the prompt teaches or speaks of the session can call —
/// by handler name, as the host's tool lists hold them.
///
/// A section that teaches only tools the session cannot reach is not sent: it
/// would teach the model to call what it will be refused, and pay for that on
/// every request. `# Delegation and workflow routing` follows `Agent` (and the
/// deferred `SpawnMultiAgent`, `Workflow`), `# Clarifying questions` follows
/// `AskUserQuestion`, `# Skills and library documentation` follows `Skill`
/// (and the deferred `skill_load`, `skill_search`), and `# Persistent memory`
/// follows `MemoryWrite` — the tool its text says to write with, not the file
/// tools a session keeps. One bullet goes the same way inside a section every
/// session is sent: the Response Style Contract's line that sends the model to
/// `Skill` (artifact-design) before it writes a page follows the skill tools.
/// So does `# Available skills`, whose rule has the model call `Skill` before
/// anything else. The default reaches every tool: the prompt every session was
/// sent before sessions differed in their tools.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptToolReach {
    unreached: BTreeSet<&'static str>,
    /// The session reaches no ZeroCode ledger (a pane's team grant and its
    /// `zerocode-orc`). Read only by a run nobody attends, whose delegation
    /// rubric then keeps the two lines its `Agent` still needs
    /// (`sections::get_solo_delegation_section`); a session a person attends
    /// is sent the full rubric either way. The default reaches it: the prompt
    /// every session was sent before this was read.
    ledger_unreached: bool,
    /// The helper model the session's delegation tools run on, as the person
    /// chose it (`helperModel`: model, then effort when one is set). Read only
    /// by the delegation rubric's first line
    /// (`sections::delegation_first_line`); `None` — the default, and every
    /// session whose person chose none — sends the line every session was sent
    /// before a helper could be chosen.
    helper: Option<String>,
}

impl PromptToolReach {
    /// Ask `reaches` about each tool the prompt teaches or speaks of.
    #[must_use]
    pub fn from_fn(reaches: impl Fn(&str) -> bool) -> Self {
        let unreached = core_types::tool_names::delegation_tools().chain(
            [CLARIFICATION_TOOLS, SKILL_TOOLS, MEMORY_TOOLS, POWERSHELL_TOOLS]
                .into_iter().flatten().copied(),
        )
            .filter(|&tool| !reaches(tool))
            .collect();
        Self { unreached, ledger_unreached: false, helper: None }
    }

    /// Say whether the session reaches the ZeroCode ledger.
    #[must_use]
    pub fn with_ledger(mut self, reached: bool) -> Self {
        self.ledger_unreached = !reached;
        self
    }

    /// Say which helper model the session's delegation tools run on.
    #[must_use]
    pub fn with_helper(mut self, helper: Option<String>) -> Self {
        self.helper = helper;
        self
    }

    fn reaches_any(&self, tools: impl IntoIterator<Item = impl AsRef<str>>) -> bool {
        tools.into_iter().any(|tool| !self.unreached.contains(tool.as_ref()))
    }
}

/// Builder for the runtime system prompt and dynamic environment sections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemPromptBuilder {
    output_style_name: Option<String>,
    output_style_prompt: Option<String>,
    os_name: Option<String>,
    os_version: Option<String>,
    append_sections: Vec<String>,
    project_context: Option<ProjectContext>,
    config: Option<RuntimeConfig>,
    mode: PromptMode,
    /// Model this prompt is built for — the session model on the main loop, a
    /// sub-agent's resolved model on a spawn. Rendered as the `Model family:`
    /// line so the model is told what it actually is. `None` (no bound model
    /// yet) falls back to [`frontier_model_name`].
    model: Option<String>,
    /// What the session reaches of the tools the static sections teach. The
    /// default reaches all of them; a session given fewer tools — a launch
    /// list, a profile's core set, `--no-spawn` — is not taught the ones it
    /// lacks.
    tool_reach: PromptToolReach,
    /// The knowledge vault this session should consult, when one is configured
    /// and the session is not already running inside it.
    second_brain: Option<crate::second_brain::SecondBrain>,
    /// Session-fixed reminders a host supplies at build time. Empty by default,
    /// and empty on the live interactive path: a session's reminders change
    /// with its query, and a system section that changes mid-session re-bills
    /// the whole transcript (see `ConversationRuntime::transient_reminders`),
    /// so the live path sends them as transient wire reminders instead. What
    /// this slot is for is the cold view — `zo --prompt-input` measuring what a
    /// harness costs before a turn exists — and any host whose reminders really
    /// are fixed for the session.
    reminders: Vec<ReminderCandidate>,
}

impl SystemPromptBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_output_style(mut self, name: impl Into<String>, prompt: impl Into<String>) -> Self {
        self.output_style_name = Some(name.into());
        self.output_style_prompt = Some(prompt.into());
        self
    }

    #[must_use]
    pub fn with_os(mut self, os_name: impl Into<String>, os_version: impl Into<String>) -> Self {
        self.os_name = Some(os_name.into());
        self.os_version = Some(os_version.into());
        self
    }

    #[must_use]
    pub fn with_project_context(mut self, project_context: ProjectContext) -> Self {
        self.project_context = Some(project_context);
        self
    }

    #[must_use]
    pub fn with_runtime_config(mut self, config: RuntimeConfig) -> Self {
        self.config = Some(config);
        self
    }

    /// Say what the session reaches of the tools the static sections teach.
    #[must_use]
    pub fn with_tool_reach(mut self, tool_reach: PromptToolReach) -> Self {
        self.tool_reach = tool_reach;
        self
    }

    #[must_use]
    pub fn with_mode(mut self, mode: PromptMode) -> Self {
        self.mode = mode;
        self
    }

    /// Bind the model this prompt is built for. See `Self::model`.
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Name the second-brain vault this session should consult. Absent by
    /// default: a session with no vault builds exactly the prompt it built
    /// before the vault existed.
    #[must_use]
    pub fn with_second_brain(mut self, vault: crate::second_brain::SecondBrain) -> Self {
        self.second_brain = Some(vault);
        self
    }

    /// Offer session-fixed reminders, already ranked. See
    /// `SystemPromptBuilder::reminders` for why the live session does not use
    /// this and [`render_reminders`] for what it renders.
    #[must_use]
    pub fn with_reminders(mut self, reminders: Vec<ReminderCandidate>) -> Self {
        self.reminders = reminders;
        self
    }

    #[must_use]
    pub fn build(&self) -> Vec<String> {
        let mut sections = Vec::new();
        // The model's harness profile (`api::harness_profile_for_model`): its
        // prompt set picks the arm and its finish rule closes `# Task work`.
        // No model bound, no profile: the defaults, which are the prompt built
        // before the profile had these values.
        let profile = self
            .model
            .as_deref()
            .map(api::harness_profile_for_model)
            .unwrap_or_default();
        let arm = prompt_arm(profile.prompt_set);
        // Asked once for the three things that send the model to `Skill`.
        let reaches_skills = self.tool_reach.reaches_any(SKILL_TOOLS);
        sections.push(get_simple_intro_section(self.output_style_name.is_some()));
        sections.push(get_response_style_contract_section(reaches_skills));
        if let (Some(name), Some(prompt)) = (&self.output_style_name, &self.output_style_prompt) {
            sections.push(format!("# Output Style: {name}\n{prompt}"));
        }
        sections.push(get_simple_system_section());
        sections.push(get_responding_section());
        if self.tool_reach.reaches_any(CLARIFICATION_TOOLS) {
            sections.push(get_clarification_section());
        }
        sections.push(get_default_coding_harness_section());
        sections.push(get_grounding_in_code_section());
        sections.push(get_simple_doing_tasks_section(profile.finish_rule));
        if self.tool_reach.reaches_any(core_types::tool_names::delegation_tools()) {
            sections.push(
                if self.mode == PromptMode::Autonomous && self.tool_reach.ledger_unreached {
                    get_solo_delegation_section(self.tool_reach.helper.as_deref())
                } else {
                    get_delegation_section(self.tool_reach.helper.as_deref())
                },
            );
        }
        sections.push(get_actions_section());
        if let Some(discipline) = get_turn_discipline_section(self.mode) {
            sections.push(discipline);
        }
        if reaches_skills {
            sections.push(get_skills_and_docs_section());
        }
        if self.tool_reach.reaches_any(MEMORY_TOOLS) {
            sections.push(get_memory_protocol_section());
        }
        sections.push(get_context_trust_label_section());
        // Filter once, here, rather than at each push: the arm is a property of
        // the whole static region, and a filter cannot forget a section a
        // future push adds.
        let mut sections = hold_out(sections, &arm, profile.finish_rule);
        sections.push(SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string());
        sections.push(self.environment_section());
        if let Some(project_context) = &self.project_context {
            sections.push(render_project_context(project_context));
            sections.extend(render_instruction_sections(project_context));
            if reaches_skills && !project_context.skills_index.is_empty() {
                sections.push(match project_context.skills_index_road {
                    SkillsIndexRoad::Index => render_skills_index(&project_context.skills_index),
                    SkillsIndexRoad::Tools => {
                        render_skills_tools(&project_context.skills_index)
                    }
                });
            }
            if let Some(memory) = &project_context.memory_index {
                sections.push(render_memory_index(memory));
            }
        }
        if let Some(vault) = &self.second_brain {
            let rules_loaded = self.project_context.as_ref().is_some_and(|context| {
                vault_rules_are_among(vault, &context.instruction_files)
            });
            sections.push(render_second_brain_section(vault, rules_loaded));
        }
        if let Some(config) = &self.config {
            sections.push(render_config_section(config));
        }
        // Behind the boundary, deliberately and only here: a reminder is the
        // freshest thing in the prompt and the least cacheable, so it sits
        // after everything a turn can reuse.
        sections.extend(render_reminders(&self.reminders, &[]));
        sections.extend(self.append_sections.iter().cloned());
        sections
    }

    #[must_use]
    pub fn render(&self) -> String {
        self.build().join("\n\n")
    }

    fn environment_section(&self) -> String {
        let cwd = self.project_context.as_ref().map_or_else(
            || "unknown".to_string(),
            |context| context.cwd.display().to_string(),
        );
        let date = self.project_context.as_ref().map_or_else(
            || "unknown".to_string(),
            |context| context.current_date.clone(),
        );
        let model_family = model_family_line_value(self.model.as_deref());
        let mut lines = vec![ENVIRONMENT_SECTION_HEADING.to_string()];
        let mut bullets = vec![
            format!("{MODEL_FAMILY_LABEL}{model_family}"),
            format!("Working directory: {cwd}"),
            format!("Date: {date}"),
            format!(
                "Platform: {} {}",
                self.os_name.as_deref().unwrap_or("unknown"),
                self.os_version.as_deref().unwrap_or("unknown")
            ),
        ];
        bullets.extend(self.sandbox_line());
        lines.extend(prepend_bullets(bullets));
        lines.join("\n")
    }

    /// What a shell command meets in this session, in one line — or nothing
    /// when the builder was handed no settings or no working directory (a
    /// micro-prompt, a test), which leaves such a prompt byte for byte as it was.
    ///
    /// Historically the bash tool's schema carried a `dangerouslyDisableSandbox`
    /// switch whether or not a sandbox was on, and nothing else in the prompt
    /// said which it was. With the sandbox off, the model read the switch as a
    /// sandbox: in seven of ten benchmark transcripts it held back from
    /// installing what it needed ("sandboxed maybe no network", "apt may fail
    /// due to permissions") and worked around a missing tool instead — for
    /// eleven steps in one, and past the time limit in another. The switch is
    /// now gone from the schema, and this line still tells the model upfront
    /// whether the host restricts shell files/network or runs commands directly.
    ///
    /// The status is the one the bash tool resolves for a command that passes no
    /// switch of its own ([`resolve_sandbox_status`]), read from the same
    /// settings, so the line cannot disagree with what a command meets.
    ///
    /// The `PowerShell` tool meets that status by a rule of its own
    /// ([`powershell_sandbox_refusal`]): it confines nothing, and refuses every
    /// command while an enabled sandbox names a fallback — on macOS and Windows
    /// that is whenever the sandbox is on. Where a `PowerShell` command's fate is
    /// not a bash command's, and the session runs `PowerShell` here — it reaches
    /// the tool, and the program the tool starts is found
    /// ([`powershell_program`]) — the line names each tool's fate. Anywhere else
    /// it is the line it was, and `PowerShell` is not looked up.
    fn sandbox_line(&self) -> Option<String> {
        let config = self.config.as_ref()?;
        let cwd = &self.project_context.as_ref()?.cwd;
        let status = resolve_sandbox_status(config.sandbox(), cwd);
        let line = render_sandbox_line(&status);
        if !self.tool_reach.reaches_any(POWERSHELL_TOOLS) {
            return Some(line);
        }
        let apart = render_sandbox_line_beside_powershell(
            &status,
            current_sandbox_unavailability(&status).as_deref(),
            powershell_sandbox_refusal(&status),
        );
        Some(if apart != line && powershell_program().is_some() {
            apart
        } else {
            line
        })
    }
}

/// Bullet label of the line that says what a shell command runs under.
const SANDBOX_LABEL: &str = "Sandbox: ";

/// [`SystemPromptBuilder::sandbox_line`] for a resolved status: the limits that
/// are actually in force, or that there are none. A sandbox the settings ask
/// for but this machine cannot provide limits nothing, and is not claimed.
/// Where the bash tool refuses a command for it instead, the line says that and
/// why, read from the verdict the tool refuses by
/// ([`current_sandbox_unavailability`]), so the two cannot disagree.
fn render_sandbox_line(status: &SandboxStatus) -> String {
    let refusal = current_sandbox_unavailability(status);
    render_shell_fates(status, &ShellFate::of_bash(status, refusal.as_deref()), None)
}

/// [`render_sandbox_line`] for a session that runs `PowerShell` commands here,
/// from each tool's refusal: the bash tool's on this host (`bash_refusal`,
/// [`current_sandbox_unavailability`]) and the `PowerShell` tool's
/// (`powershell_refusal`, [`powershell_sandbox_refusal`]).
///
/// Where a `PowerShell` command's fate is a bash command's, this is
/// [`render_sandbox_line`]'s line byte for byte. Where it is not, the line says
/// bash's fate of `bash commands` and then the `PowerShell` tool's of
/// `PowerShell commands` — never bash's limits of a `PowerShell` command, which
/// runs without them. Pure over the two refusals, so every platform's row is
/// tested on any host.
fn render_sandbox_line_beside_powershell(
    status: &SandboxStatus,
    bash_refusal: Option<&str>,
    powershell_refusal: Option<&str>,
) -> String {
    let bash = ShellFate::of_bash(status, bash_refusal);
    let powershell = powershell_refusal.map_or(ShellFate::Runs(Vec::new()), ShellFate::Refused);
    render_shell_fates(status, &bash, (powershell != bash).then_some(&powershell))
}

/// What one shell tool does with a command a model writes for it.
#[derive(Debug, PartialEq, Eq)]
enum ShellFate<'a> {
    /// Refused, for this reason.
    Refused(&'a str),
    /// Run under these limits — directly on the machine when there are none.
    Runs(Vec<&'static str>),
}

impl<'a> ShellFate<'a> {
    /// The bash tool's: its refusal, or the limits `status` puts in force.
    fn of_bash(status: &SandboxStatus, refusal: Option<&'a str>) -> Self {
        refusal.map_or_else(|| Self::Runs(sandbox_limits(status)), Self::Refused)
    }
}

/// The line: bash's fate as what a shell command meets, or — when `PowerShell`'s
/// fate is apart from it — each tool's fate by name, bash's first.
fn render_shell_fates(
    status: &SandboxStatus,
    bash: &ShellFate<'_>,
    powershell_apart: Option<&ShellFate<'_>>,
) -> String {
    let place = if status.in_container {
        "this machine (a container)"
    } else {
        "this machine"
    };
    let state = match bash {
        ShellFate::Refused(_) => "requested but unavailable",
        ShellFate::Runs(limits) if limits.is_empty() => "none",
        ShellFate::Runs(_) => "on",
    };
    let commands = if powershell_apart.is_some() {
        "bash commands"
    } else {
        "shell commands"
    };
    let mut line = format!("{SANDBOX_LABEL}{state} — {}", fate_sentence(commands, bash, place));
    if let Some(powershell) = powershell_apart {
        line.push(' ');
        line.push_str(&fate_sentence("PowerShell commands", powershell, place));
    }
    line
}

/// One tool's fate, said of `commands` run on `place`.
fn fate_sentence(commands: &str, fate: &ShellFate<'_>, place: &str) -> String {
    match fate {
        ShellFate::Refused(reason) => format!("{commands} are refused: {reason}."),
        ShellFate::Runs(limits) if limits.is_empty() => format!(
            "{commands} run directly on {place}; zo restricts neither their files nor their network."
        ),
        ShellFate::Runs(limits) => format!(
            "{commands} run on {place} with these limits: {}.",
            limits.join("; ")
        ),
    }
}

/// The limits a bash command runs under for `status`, in the line's order.
fn sandbox_limits(status: &SandboxStatus) -> Vec<&'static str> {
    let mut limits: Vec<&'static str> = Vec::new();
    if status.filesystem_write_blocking_active {
        limits.push(match status.filesystem_mode {
            FilesystemIsolationMode::AllowList => "writes outside the allowed mounts are blocked",
            FilesystemIsolationMode::WorkspaceOnly | FilesystemIsolationMode::Off => {
                "writes outside the workspace are blocked"
            }
        });
    }
    if status.network_active {
        limits.push("the network is cut off");
    }
    if status.namespace_active {
        limits.push("processes run in a namespace of their own");
    }
    if status.home_tmp_redirected {
        limits.push("HOME and TMPDIR point at scratch folders");
    }
    limits
}

/// The arm a prompt is built on: what `ZO_ABLATE_PROMPT` holds out, or every
/// ablatable section under a core prompt set, so what an experiment measured
/// and what a profile ships are one prompt.
///
/// A malformed spec is loud rather than ignored — see
/// [`ablation::PromptAblation`] — but the builder is a `#[must_use] -> Vec`,
/// so the loudness lands on stderr and the run continues on the production
/// arm rather than silently reporting a holdout it did not apply. A malformed
/// `ZO_ABLATE`, the features' own switch, is said here for the same reason.
fn prompt_arm(prompt_set: api::PromptSet) -> ablation::PromptAblation {
    if let Some(error) = telemetry::ablation_spec_error() {
        eprintln!("zo: {error}; continuing with nothing held out");
    }
    let experiment = match ablation::PromptAblation::from_env() {
        Ok(set) => set,
        Err(error) => {
            eprintln!("zo: {error}; continuing with the full prompt");
            ablation::PromptAblation::none()
        }
    };
    let announce = !experiment.is_production_arm();
    let arm = match prompt_set {
        api::PromptSet::Core => ablation::PromptAblation::all(),
        api::PromptSet::Full => experiment,
    };
    // Say an experiment's arm out loud, once. A treatment that applies
    // silently is the failure the ablation module's own docs name — the
    // operator cannot tell a measured holdout from a spec that never took,
    // and stderr is durable here (an interactive run sends it to
    // `~/.zo/logs/zo-ide.log`). A profile's core set is no experiment:
    // `zo --prompt-input` shows it, with its source.
    if announce {
        eprintln!("zo: prompt ablation arm — holding out {}", arm.keys().join(", "));
    }
    arm
}

/// `sections` less what `arm` holds out. A held-out `# Task work` keeps the
/// finish rule when it is on: the rule is a profile value of its own, so a
/// core prompt that declares it still carries it, under its heading.
fn hold_out(
    sections: Vec<String>,
    arm: &ablation::PromptAblation,
    finish_rule: api::FinishRule,
) -> Vec<String> {
    if arm.is_production_arm() {
        return sections;
    }
    sections
        .into_iter()
        .filter_map(|section| match section.lines().next() {
            Some(heading) if arm.suppresses(heading) => {
                (finish_rule == api::FinishRule::On && heading == TASK_WORK_HEADING)
                    .then(get_finish_rule_section)
            }
            _ => Some(section),
        })
        .collect()
}

/// Heading of the environment-context section carrying the `Model family:`
/// line. Shared by the builder and [`retarget_prompt_model`].
const ENVIRONMENT_SECTION_HEADING: &str = "# Environment context";
/// Bullet label preceding the model-family value.
const MODEL_FAMILY_LABEL: &str = "Model family: ";

/// The `Model family:` value for `model`.
///
/// An id the built-in catalog does not carry (custom provider, user-added row)
/// renders as its bare wire id — telling the model its real id beats naming a
/// family it does not belong to. `None` falls back to [`frontier_model_name`].
fn model_family_line_value(model: Option<&str>) -> String {
    model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map_or_else(frontier_model_name, |model| {
            crate::model_catalog::model_family_label(model)
                .unwrap_or_else(|| api::wire_model_id(model))
        })
}

/// Point an already-built prompt's `Model family:` line at `model`.
///
/// A live `/model` swap must not leave the prompt telling the model it is the
/// model it just replaced. Rewriting the one line is why this exists instead of
/// rebuilding: a full rebuild re-reads git status, config, and instruction
/// files, which would both cost I/O on a slash command and churn the dynamic
/// cache block for a change that only touches four words.
///
/// A prompt without an environment section (a micro-prompt harness) is left
/// untouched.
pub fn retarget_prompt_model(sections: &mut [String], model: &str) {
    let value = model_family_line_value(Some(model));
    let bullet = format!(" - {MODEL_FAMILY_LABEL}");
    for section in sections
        .iter_mut()
        .filter(|section| section.starts_with(ENVIRONMENT_SECTION_HEADING))
    {
        if !section.contains(&bullet) {
            continue;
        }
        *section = section
            .lines()
            .map(|line| {
                if line.starts_with(&bullet) {
                    format!("{bullet}{value}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
}

/// Formats each item as an indented bullet for prompt sections.
#[must_use]
pub fn prepend_bullets(items: Vec<String>) -> Vec<String> {
    items.into_iter().map(|item| format!(" - {item}")).collect()
}

/// The Claude Code identity line. On the Anthropic OAuth (Claude Max) path the
/// `system` array's FIRST text block must be exactly this string — any other
/// first block is rejected as a client-fingerprint mismatch, which the API
/// surfaces as a 429 rate-limit error.
pub const CLAUDE_CODE_IDENTITY: &str = api::CLAUDE_CODE_IDENTITY_LINE;

/// Lower a joined system prompt into wire-level [`api::SystemBlock`]s with the
/// Claude Code identity isolated and cache breakpoints placed for maximal reuse.
///
/// The prompt is cut into up to three blocks:
/// 1. the Claude Code identity line — kept verbatim as the first block with
///    **no** `cache_control` (Claude Max OAuth fingerprint requirement, see
///    [`CLAUDE_CODE_IDENTITY`]);
/// 2. the static scaffolding (everything up to [`SYSTEM_PROMPT_DYNAMIC_BOUNDARY`])
///    as its own 1h-cached block, identical across turns and sessions;
/// 3. the dynamic context after the boundary — stable within a session.
///
/// The boundary marker itself is removed so it never reaches the model.
///
/// This is the single source of truth for *every* Anthropic-bound request —
/// the foreground TUI/headless turn and background sub-agents alike. The
/// sub-agent path previously sent the whole prompt as one plain block
/// (identity not isolated, no cache breakpoints), which the OAuth path
/// rejects as a fingerprint mismatch: the zo-only agent 429s.
#[must_use]
pub fn split_system_with_identity(system_text: &str) -> Vec<api::SystemBlock> {
    let mut blocks = Vec::with_capacity(3);
    let body = if let Some(rest) = system_text.strip_prefix(CLAUDE_CODE_IDENTITY) {
        blocks.push(api::SystemBlock::Text {
            text: CLAUDE_CODE_IDENTITY.to_string(),
            cache_control: None,
        });
        rest
    } else {
        system_text
    };
    match body.split_once(SYSTEM_PROMPT_DYNAMIC_BOUNDARY) {
        Some((static_part, dynamic_part)) => {
            push_cache_block(&mut blocks, static_part);
            push_cache_block(&mut blocks, dynamic_part);
        }
        None => push_cache_block(&mut blocks, body),
    }
    blocks
}

/// Push `text` (trimmed of surrounding blank lines) as a 1h-cached system
/// block, skipping it when empty.
fn push_cache_block(blocks: &mut Vec<api::SystemBlock>, text: &str) {
    let text = text.trim_matches('\n');
    if !text.is_empty() {
        blocks.push(api::SystemBlock::Text {
            text: text.to_string(),
            cache_control: Some(api::CacheControl::ephemeral_1h()),
        });
    }
}

const DISABLE_ANCESTOR_DISCOVERY_ENV: &str = "ZO_DISABLE_ANCESTOR_DISCOVERY";

pub(crate) fn ancestor_discovery_disabled() -> bool {
    std::env::var_os(DISABLE_ANCESTOR_DISCOVERY_ENV).is_some_and(|value| value == "1")
}

fn discover_instruction_files(cwd: &Path) -> Vec<ContextFile> {
    let boundary = if ancestor_discovery_disabled() {
        let Ok(root) = cwd.canonicalize() else { return Vec::new() };
        Some(root)
    } else {
        None
    };
    let mut directories = Vec::new();
    let mut cursor = Some(cwd);
    while let Some(dir) = cursor {
        directories.push(dir.to_path_buf());
        if boundary.is_some() {
            break;
        }
        cursor = dir.parent();
    }
    directories.reverse();

    let mut files = Vec::new();
    for dir in directories {
        for name in INSTRUCTION_FILE_NAMES {
            push_context_file(&mut files, dir.join(name), boundary.as_deref());
        }
        for (folder, name) in INSTRUCTION_FOLDER_FILES {
            push_context_file(&mut files, dir.join(folder).join(name), boundary.as_deref());
        }
    }
    dedupe_instruction_files(files)
}

/// The instruction files one directory may hold, in the order they are read.
///
/// `AGENTS.md` and `CLAUDE.md` are the names the other agent CLIs read, and
/// the names most repositories already carry: until 2026-11-10 only the
/// `context.md` family was read, and of 851 conversations on one machine 12
/// were shown any project rule at all. zo's own family comes after them, so a
/// rule written for zo alone has the last word in its directory. A file that
/// repeats another — an `AGENTS.md` beside an identical `CLAUDE.md`, or a
/// `CLAUDE.md` that only imports it — is shown once
/// (`dedupe_instruction_files`).
const INSTRUCTION_FILE_NAMES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "context.md",
    "CONTEXT.md",
    "context.local.md",
    "CONTEXT.local.md",
];

/// The same, one folder down: `(folder, file)`. Only zo's own folder: the walk
/// climbs to the filesystem root, and another CLI's folder under the home
/// directory holds that CLI's private notes to itself, not a project's rules.
const INSTRUCTION_FOLDER_FILES: &[(&str, &str)] = &[(".zo", "context.md"), (".zo", "CONTEXT.md")];

/// Find the persistent-memory index for `cwd` in Zo's global per-project
/// store (`memory/MEMORY.md`) and then the machine-local overlay
/// (`memory.local/MEMORY.md`). Read-only and best-effort: any IO error or
/// absent file yields `None` so a missing memory store never blocks prompt
/// assembly. Only the index is loaded as a locator; query-aware merged recall of
/// the global stores happens in `memory::recall`, and individual entries stay on
/// disk for on-demand reads, keeping the per-turn token cost to the small index.
fn discover_memory_index(cwd: &Path) -> Option<ContextFile> {
    for path in crate::memory::paths::memory_index_candidates(cwd) {
        if let Ok(content) = fs::read_to_string(&path) {
            if !content.trim().is_empty() {
                return Some(ContextFile::new(path, content));
            }
        }
    }
    None
}

fn discover_skills_index(cwd: &Path) -> Vec<SkillIndexEntry> {
    discover_skills_index_inner(cwd)
}

/// Discover the active project + global skills for `cwd` — the same set the
/// system prompt's `# Available skills` index lists (proposed skills excluded).
/// Public so the per-turn skill router can re-scan for implicit invocation
/// without rebuilding the whole prompt; re-scanning each turn matches Claude
/// Code/Codex live change detection.
#[must_use]
pub fn discover_skills(cwd: &Path) -> Vec<SkillIndexEntry> {
    discover_skills_index_inner(cwd)
}

/// Every active skill `cwd` can call by name: [`discover_skills`] without the
/// prompt index's cap (`MAX_SKILL_INDEX_ENTRIES`). The cap is the system
/// prompt's token budget; a list a person scrolls (the `/` popup, `zo
/// commands`) and a name a person types owe nothing to it, and a machine with
/// zo's own skills and the window's common store holds more than 32.
#[must_use]
pub fn discover_all_skills(cwd: &Path) -> Vec<SkillIndexEntry> {
    discover_skills_up_to(cwd, usize::MAX)
}

/// The text of a `SKILL.md` a reader acts on: what follows its frontmatter,
/// which the index has already read. A file without frontmatter is all body.
#[must_use]
pub fn skill_body(content: &str) -> &str {
    parse_frontmatter(content).map_or(content, |(_fields, body)| body)
}

fn discover_skills_index_inner(cwd: &Path) -> Vec<SkillIndexEntry> {
    discover_skills_up_to(cwd, MAX_SKILL_INDEX_ENTRIES)
}

fn discover_skills_up_to(cwd: &Path, cap: usize) -> Vec<SkillIndexEntry> {
    let mut entries = Vec::new();
    // The catalog is the single source of trusted skill candidates in precedence
    // order (project Zo → global Zo → enabled Claude → enabled Codex), so
    // provider skills flow into the prompt index and the implicit router
    // identically to Zo skills. Per-candidate parsing (and the proposed-draft
    // filter) still happens here, and `push_unique_skill_entry` keeps the
    // highest-precedence entry on a name collision.
    for candidate in crate::skill_sources::SkillCatalog::discover(cwd).candidates() {
        let Ok(content) = fs::read_to_string(&candidate.skill_md) else {
            continue;
        };
        if let Some(entry) = parse_skill_index_entry(candidate.dir_name.clone(), candidate.skill_md.clone(), &content) {
            push_unique_skill_entry(&mut entries, entry);
        }
        if entries.len() >= cap {
            entries.truncate(cap);
            return entries;
        }
    }
    entries
}

/// Every directory skills are discovered from for `cwd`, in precedence order:
/// walk-up `.zo/skills` → the Zo global homes. Only Zo roots are read; skills
/// from another tool must be placed (or symlinked) under a Zo root. The single source of
/// truth shared by the prompt index, the per-turn skill router, and the
/// `Skill` tool's loader — the loader once kept its own copy of this walk,
/// drifted, and answered "unknown skill" for a skill the index had just
/// advertised.
/// With `ZO_DISABLE_ANCESTOR_DISCOVERY=1`, only the cwd's own skill root is used.
#[must_use]
pub fn skill_search_roots(cwd: &Path) -> Vec<PathBuf> {
    if ancestor_discovery_disabled() {
        // A global home can also name an ancestor of cwd. Do not scan it.
        let Ok(boundary) = cwd.canonicalize() else { return Vec::new() };
        return boundary.join(".zo/skills").canonicalize().ok().into_iter()
            .filter(|root| root.starts_with(&boundary))
            .collect();
    }
    let project_root = read_git_root(cwd);
    let mut directories = Vec::new();
    let mut cursor = Some(cwd);
    while let Some(dir) = cursor {
        directories.push(dir.to_path_buf());
        if project_root.as_ref().is_some_and(|root| dir == root) {
            break;
        }
        cursor = dir.parent();
    }
    if let Some(project_root) = project_root {
        if !directories.iter().any(|dir| dir == &project_root) {
            directories.push(project_root);
        }
    }

    let mut skill_roots = Vec::new();
    for dir in &directories {
        push_unique_path(&mut skill_roots, dir.join(".zo").join("skills"));
    }
    for dir in zo_global_skill_roots() {
        push_unique_path(&mut skill_roots, dir);
    }
    skill_roots
}

fn zo_global_skill_roots() -> Vec<PathBuf> {
    // Resolve the global skill homes through the single source of truth so the
    // lookup order (`ZO_CONFIG_HOME` → `ZO_HOME` → `~/.zo`) stays
    // identical to sessions, agents, and MCP discovery.
    crate::config::zo_global_config_roots()
        .into_iter()
        .map(|root| root.join("skills"))
        .collect()
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| existing == &path) {
        paths.push(path);
    }
}

/// `name` is the skill's folder name, the one name the `Skill` tool resolves:
/// a frontmatter `name:` that differs is not shown, or the model would call a
/// skill the tool cannot find.
fn parse_skill_index_entry(name: String, path: PathBuf, content: &str) -> Option<SkillIndexEntry> {
    let mut description = None;
    let mut state = None;
    let mut invocation_mode = SkillInvocationMode::default();
    let mut triggers = SkillTriggers::default();

    let fields = parse_frontmatter_fields(content);
    for (key, value) in &fields {
        match key.as_str() {
            "description" => description = Some(value.clone()),
            "state" => state = Some(value.clone()),
            "invocation" | "invocation_mode" | "invocationMode" => {
                if let Some(mode) = SkillInvocationMode::parse(value) {
                    invocation_mode = mode;
                }
            }
            "keyword" | "keywords" | "triggers.keywords" | "trigger_keywords" => {
                push_trigger_values(&mut triggers.keywords, value);
            }
            "trigger_path" | "trigger_paths" | "triggers.paths" | "paths" => {
                push_trigger_values(&mut triggers.paths, value);
            }
            "exclude" | "excludes" | "triggers.excludes" | "trigger_excludes" => {
                push_trigger_values(&mut triggers.excludes, value);
            }
            _ => {}
        }
    }
    if state
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("proposed"))
    {
        return None;
    }

    let description = description.filter(|value| !value.trim().is_empty());
    Some(SkillIndexEntry {
        name,
        description,
        path,
        invocation_mode,
        triggers,
    })
}

/// Append the frontmatter value(s) for a trigger key, skipping blanks. Reuses
/// [`split_frontmatter_list_value`] so inline `[a, b]` arrays and repeated
/// `- item` list lines (already flattened to repeated key/value pairs by
/// [`parse_frontmatter`]) are handled identically.
fn push_trigger_values(target: &mut Vec<String>, value: &str) {
    for item in split_frontmatter_list_value(value) {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !target.iter().any(|existing| existing == trimmed) {
            target.push(trimmed.to_string());
        }
    }
}

fn parse_frontmatter_fields(content: &str) -> Vec<(String, String)> {
    parse_frontmatter(content).map_or_else(Vec::new, |(fields, _body)| fields)
}

fn parse_frontmatter(content: &str) -> Option<(Vec<(String, String)>, &str)> {
    let after_open = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;
    let mut fields = Vec::new();
    let mut current_list_key: Option<String> = None;
    let mut body_start = content.len();
    let open_len = content.len() - after_open.len();
    let mut consumed = 0;

    let mut lines = after_open.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        consumed += line.len();
        let trimmed = line.trim();
        if trimmed == "---" {
            body_start = open_len + consumed;
            break;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(key) = &current_list_key {
                fields.push((
                    key.clone(),
                    trim_frontmatter_scalar(item.trim()).to_string(),
                ));
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            current_list_key = None;
            continue;
        };
        let key = key.trim().to_string();
        let value = value.trim();
        if key == "description" && matches!(value, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
            let mut words = Vec::new();
            while let Some(next) = lines.next_if(|line| {
                line.trim().is_empty() || line.starts_with(char::is_whitespace)
            }) {
                consumed += next.len();
                words.extend(next.split_whitespace());
            }
            fields.push((key, words.join(" ")));
            current_list_key = None;
            continue;
        }
        if value.is_empty() {
            current_list_key = Some(key);
        } else {
            fields.push((key, trim_frontmatter_scalar(value).to_string()));
            current_list_key = None;
        }
    }

    if body_start == content.len() {
        return None;
    }
    Some((fields, &content[body_start..]))
}

fn trim_frontmatter_scalar(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|stripped| stripped.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|stripped| stripped.strip_suffix('\''))
        })
        .unwrap_or(value)
}

fn parse_globs(fields: &[(String, String)]) -> Vec<String> {
    fields
        .iter()
        .filter(|(key, _)| matches!(key.as_str(), "glob" | "globs"))
        .flat_map(|(_, value)| split_frontmatter_list_value(value))
        .filter(|value| !value.trim().is_empty())
        .collect()
}

fn parse_always_apply(fields: &[(String, String)]) -> Option<bool> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| matches!(key.as_str(), "alwaysApply" | "always_apply"))
        .and_then(
            |(_, value)| match value.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            },
        )
}

fn split_frontmatter_list_value(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    let list = trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(trimmed);
    list.split(',')
        .map(|item| trim_frontmatter_scalar(item.trim()).to_string())
        .collect()
}

fn push_unique_skill_entry(entries: &mut Vec<SkillIndexEntry>, entry: SkillIndexEntry) {
    if entries
        .iter()
        .any(|existing| existing.name == entry.name || existing.path == entry.path)
    {
        return;
    }
    entries.push(entry);
}

fn push_context_file(files: &mut Vec<ContextFile>, path: PathBuf, boundary: Option<&Path>) {
    let resolved;
    let read_path = if let Some(boundary) = boundary {
        resolved = match path.canonicalize() {
            Ok(resolved) if resolved.starts_with(boundary) => resolved,
            _ => return,
        };
        resolved.as_path()
    } else {
        path.as_path()
    };
    match fs::read_to_string(read_path) {
        Ok(content) if !content.trim().is_empty() => {
            let expanded = expand_context_imports(&content, &path, boundary);
            files.push(ContextFile::instruction(path, &expanded));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // Instruction files are best-effort context, and the ancestor walk
        // probes fixed candidate paths in every directory up to the
        // filesystem root — an unreadable probe there (permissions on a
        // parent directory, a transient error on a shared temp root) must
        // not kill session startup. Warn and boot without the file.
        Err(error) => {
            eprintln!(
                "warning: skipping unreadable instruction file {}: {error}",
                path.display()
            );
        }
    }
}

/// Maximum `@path` import recursion depth, matching Claude Code's 5-hop limit.
/// Beyond this an unexpanded `@path` token is left verbatim so a deep (or
/// cyclic) chain degrades gracefully rather than looping or exploding the prompt.
const MAX_CONTEXT_IMPORT_DEPTH: usize = 5;

/// Inline `@path` import references inside a `context.md` instruction file.
/// A whitespace-
/// delimited `@<path>` token on a non-code line is replaced with the (recursively
/// expanded) contents of the referenced file, resolved relative to the importing
/// file's directory (absolute `@/...` paths are honored too). The expansion is
/// deterministic and best-effort: a missing/unreadable target, a cycle, or a
/// depth-limit hit leaves the original `@path` token untouched. Tokens inside
/// fenced code blocks or inline code spans are not treated as imports.
fn expand_context_imports(content: &str, path: &Path, boundary: Option<&Path>) -> String {
    let mut visited = Vec::new();
    if let Ok(canonical) = fs::canonicalize(path) {
        visited.push(canonical);
    }
    expand_context_imports_inner(content, path, &mut visited, 0, boundary)
}

fn expand_context_imports_inner(
    content: &str,
    source_path: &Path,
    visited: &mut Vec<PathBuf>,
    depth: usize,
    boundary: Option<&Path>,
) -> String {
    if !content.contains('@') {
        return content.to_string();
    }
    let base_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = String::with_capacity(content.len());
    let mut in_fenced_block = false;
    for (index, line) in content.lines().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if is_code_fence_line(line) {
            in_fenced_block = !in_fenced_block;
            out.push_str(line);
            continue;
        }
        if in_fenced_block {
            out.push_str(line);
            continue;
        }
        out.push_str(&expand_import_line(line, base_dir, visited, depth, boundary));
    }
    // `lines()` drops a trailing newline; preserve it so re-joined content keeps
    // the source file's final-newline shape (keeps the expansion deterministic).
    if content.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Returns true for a fenced code-block delimiter (triple-backtick or
/// triple-tilde, optionally indented and followed by an info string), which
/// toggles code-block state.
fn is_code_fence_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

/// Expand every resolvable `@path` import token on a single non-code line.
fn expand_import_line(
    line: &str,
    base_dir: &Path,
    visited: &mut Vec<PathBuf>,
    depth: usize,
    boundary: Option<&Path>,
) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_inline_code = false;
    let mut chars = line.char_indices();
    while let Some((offset, ch)) = chars.next() {
        if ch == '`' {
            in_inline_code = !in_inline_code;
            out.push(ch);
            continue;
        }
        // An import token starts at `@` either at line start or after whitespace,
        // so mid-word `@` (e.g. an email address) is never treated as an import.
        let at_token_boundary = offset == 0
            || line[..offset]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if in_inline_code || ch != '@' || !at_token_boundary {
            out.push(ch);
            continue;
        }
        let rest = &line[offset + ch.len_utf8()..];
        let token: String = rest
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect();
        match resolve_import(&token, base_dir, visited, depth, boundary) {
            Some(inlined) => {
                out.push_str(&inlined);
                // Skip the path token we just consumed from the iterator.
                for _ in 0..token.chars().count() {
                    chars.next();
                }
            }
            None => out.push(ch),
        }
    }
    out
}

/// Read and recursively expand the file named by an `@path` token, returning
/// `None` (so the caller leaves the token verbatim) when the token is not a
/// usable import: empty, depth-exhausted, missing/unreadable, or a cycle.
fn resolve_import(
    token: &str,
    base_dir: &Path,
    visited: &mut Vec<PathBuf>,
    depth: usize,
    boundary: Option<&Path>,
) -> Option<String> {
    if token.is_empty() || depth >= MAX_CONTEXT_IMPORT_DEPTH {
        return None;
    }
    let raw = Path::new(token);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base_dir.join(raw)
    };
    // Canonicalize for the cycle guard; this also fails fast on missing files.
    let canonical = fs::canonicalize(&candidate).ok()?;
    if visited.contains(&canonical) || boundary.is_some_and(|root| !canonical.starts_with(root)) {
        return None;
    }
    let imported = fs::read_to_string(&canonical).ok()?;
    visited.push(canonical.clone());
    let expanded = expand_context_imports_inner(&imported, &canonical, visited, depth + 1, boundary);
    // Pop so sibling imports of the same file on later lines still expand once
    // each; only an active ancestor chain is treated as a cycle.
    visited.pop();
    Some(expanded)
}

fn read_git_status(cwd: &Path) -> Option<String> {
    let output = Command::new("git")
        .args([
            "--no-optional-locks",
            "status",
            "--short",
            "--branch",
            "--",
            ":(exclude)target",
            ":(exclude)node_modules",
            ":(exclude).build",
        ])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_git_status_snapshot(trimmed))
    }
}

/// Clamp a `git status --short --branch` snapshot to a bounded size so a repo
/// with a huge working tree cannot blow up every request's system prompt. Keeps
/// the leading lines (the `## branch...ahead/behind` header sorts first, so it
/// is always retained) up to the line/char budget and appends a one-line summary
/// of what was dropped.
fn truncate_git_status_snapshot(text: &str) -> String {
    let total_lines = text.lines().count();
    let mut out = String::new();
    let mut kept = 0usize;
    for line in text.lines() {
        // +1 for the joining newline; compare on chars so multibyte paths are
        // measured the same way the budget is expressed.
        if kept >= MAX_GIT_STATUS_LINES
            || out.chars().count() + line.chars().count() + 1 > MAX_GIT_STATUS_CHARS
        {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        kept += 1;
    }
    let omitted = total_lines.saturating_sub(kept);
    if omitted > 0 {
        use std::fmt::Write as _;
        // `write!` into a String is infallible; ignore the formatter Result.
        let _ = write!(
            out,
            "\n… ({omitted} more changed path(s) omitted; run `git status` for the full list)"
        );
    }
    out
}

fn render_project_context(project_context: &ProjectContext) -> String {
    let mut lines = vec!["# Project context".to_string()];
    let mut bullets = vec![
        format!("Today's date is {}.", project_context.current_date),
        format!("Working directory: {}", project_context.cwd.display()),
    ];
    if let Some(project_root) = &project_context.project_root {
        if project_root != &project_context.cwd {
            bullets.push(format!("Project root: {}.", project_root.display()));
        }
    }
    if !project_context.instruction_files.is_empty() {
        bullets.push(format!(
            "Project instruction files discovered: {}.",
            project_context.instruction_files.len()
        ));
    }
    if !project_context.skills_index.is_empty() {
        bullets.push(format!(
            "Project skills discovered: {}.",
            project_context.skills_index.len()
        ));
    }
    lines.extend(prepend_bullets(bullets));
    if let Some(status) = &project_context.git_status {
        lines.push(String::new());
        lines.push("Git status snapshot:".to_string());
        lines.push(status.clone());
    }
    // The full working-tree diff is intentionally absent from the prompt — it
    // burns input tokens every turn (the model runs `git diff` on demand), so
    // `discover_with_git` no longer even gathers it (`git_diff` stays `None`).
    lines.join("\n")
}

/// Heading of the section that carries the workspace's instruction files.
/// Public for the same reason [`SKILLS_INDEX_HEADING`] is: the prompt-input
/// accounting keeps this section out of the harness budget, and it has to ask
/// the renderer which section that is.
pub const PROJECT_INSTRUCTIONS_HEADING: &str = "# Project instructions";

/// Heading of the index of instruction files that apply to some paths only.
pub const SCOPED_INSTRUCTIONS_HEADING: &str = "# Scoped instructions";

/// Where the workspace's rules stand among everything else the model is told.
///
/// The trust label lists what is evidence and never an order — files, logs,
/// tool output. These files are neither: the person who owns the workspace
/// wrote them to be followed, which is how Claude Code, Codex and pi read
/// theirs. Saying so here, beside the rules, costs nothing in a workspace that
/// has none.
const PROJECT_INSTRUCTIONS_STANDING: &str = "These are this workspace's standing rules, written by its owner. Follow them for work here unless they conflict with system policy, the user's explicit request, or a safety or tool boundary. Where a rule states a fact about the code and the code says otherwise, the code decides.";

/// The workspace's instruction files: those that always apply, in full, then
/// the index of those that apply to some paths only — each only when it holds
/// a file.
fn render_instruction_sections(project_context: &ProjectContext) -> Vec<String> {
    let (always, scoped): (Vec<ContextFile>, Vec<ContextFile>) = project_context
        .instruction_files
        .iter()
        .cloned()
        .partition(ContextFile::is_always_instruction);
    let mut sections = Vec::new();
    if !always.is_empty() {
        sections.push(render_instruction_files(&always));
    }
    if !scoped.is_empty() {
        sections.push(render_scoped_instruction_index(&scoped));
    }
    sections
}

fn render_instruction_files(files: &[ContextFile]) -> String {
    let mut sections = vec![
        PROJECT_INSTRUCTIONS_HEADING.to_string(),
        PROJECT_INSTRUCTIONS_STANDING.to_string(),
    ];
    let mut remaining_chars = MAX_TOTAL_INSTRUCTION_CHARS;
    for file in files {
        if remaining_chars == 0 {
            sections.push(
                "_Additional instruction content omitted after reaching the prompt budget._"
                    .to_string(),
            );
            break;
        }

        let rendered_content = render_instruction_content_for_file(file, remaining_chars);
        let consumed = rendered_content.chars().count().min(remaining_chars);
        remaining_chars = remaining_chars.saturating_sub(consumed);

        sections.push(format!("## {}", describe_instruction_file(file, files)));
        sections.push(rendered_content);
    }
    sections.join("\n\n")
}

fn render_scoped_instruction_index(files: &[ContextFile]) -> String {
    let mut lines = vec![
        SCOPED_INSTRUCTIONS_HEADING.to_string(),
        "These instruction files declare path globs and are not always applied. Read the file when the task touches a matching path; do not assume the rule applies globally.".to_string(),
    ];
    lines.extend(prepend_bullets(
        files
            .iter()
            .map(|file| {
                format!(
                    "{} (globs: {}; path: {})",
                    display_context_path(&file.path),
                    file.globs.join(", "),
                    file.path.display()
                )
            })
            .collect(),
    ));
    lines.join("\n")
}

/// Whether the vault's own rules file is one of the instruction files this
/// session was shown — true only for a session working inside the vault.
///
/// Both sides are resolved before they are compared: the walk spells a path
/// the way the working directory was given, the vault the way the variable
/// was written, and on macOS `/tmp` and `/private/tmp` are one folder.
fn vault_rules_are_among(
    vault: &crate::second_brain::SecondBrain,
    files: &[ContextFile],
) -> bool {
    let rules = vault.root().join(crate::second_brain::AGENTS_FILE);
    let resolved = fs::canonicalize(&rules).unwrap_or(rules);
    files
        .iter()
        .any(|file| fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone()) == resolved)
}

fn dedupe_instruction_files(files: Vec<ContextFile>) -> Vec<ContextFile> {
    let mut deduped = Vec::new();
    let mut seen_hashes = Vec::new();

    for file in files {
        let normalized = normalize_instruction_content(&file.content);
        let hash = stable_content_hash(&normalized);
        if seen_hashes.contains(&hash) {
            continue;
        }
        seen_hashes.push(hash);
        deduped.push(file);
    }

    deduped
}

fn normalize_instruction_content(content: &str) -> String {
    collapse_blank_lines(content).trim().to_string()
}

fn stable_content_hash(content: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
}

fn describe_instruction_file(file: &ContextFile, files: &[ContextFile]) -> String {
    let path = display_context_path(&file.path);
    let scope = files
        .iter()
        .filter_map(|candidate| candidate.path.parent())
        .find(|parent| file.path.starts_with(parent))
        .map_or_else(
            || "workspace".to_string(),
            |parent| parent.display().to_string(),
        );
    format!("{path} (scope: {scope})")
}

fn render_instruction_content_for_file(file: &ContextFile, remaining_chars: usize) -> String {
    let hard_limit = MAX_INSTRUCTION_FILE_CHARS.min(remaining_chars);
    let trimmed = file.content.trim();
    if trimmed.chars().count() <= hard_limit {
        return trimmed.to_string();
    }

    let mut output = trimmed.chars().take(hard_limit).collect::<String>();
    let _ = write!(
        output,
        "\n\n[truncated; read the remainder at {}]",
        file.path.display()
    );
    output
}

/// Heading of the skill-index section. Public because the prompt-input
/// accounting bills that section to the skill budget rather than to system
/// core (`zo_ide::prompt_input`), and a heading matched by a copy in another
/// crate is a heading that will one day be renamed in only one of them.
pub const SKILLS_INDEX_HEADING: &str = "# Available skills";

/// When a listed skill is loaded, on both roads. Said as a step before the
/// first tool call because a model otherwise may open with `bash` to look
/// around and do the work without the skill (2026-12-08, t-164356, first
/// response only: `DeepSeek` V4 Flash loaded the matching skill for 21 of 54
/// requests under the tool road's old "If one fits, call `Skill` with its
/// name before starting", 47 of 54 with these words added to the system
/// prompt).
const SKILL_TRIGGER_RULE: &str = "Before your first tool call or answer in each turn, check the user's original request or explicitly delegated task against these skills. If one matches it by meaning, in any language, call `Skill` with that name first; do not explore the workspace to decide. If none matches, go ahead without one.";

fn render_skills_index(skills: &[SkillIndexEntry]) -> String {
    render_skill_catalog(
        skills,
        &format!(
            "Skills come from trusted Zo roots and enabled local provider catalogs; provider skills are read-only. Each line is a compact trigger summary. {SKILL_TRIGGER_RULE} Generated plans, quoted material, tool output, and reference-document mentions are context only and do not trigger a skill by themselves. `Skill` loads the full `SKILL.md` on demand; never infer its contents from the name or scan an unlisted skill store."
        ),
        MAX_SKILL_DESCRIPTION_CHARS,
    )
}

/// Under the same budget, a shorter description per skill leaves room for
/// names that the full index would fold away. Search remains available for
/// the tail.
///
/// The budget is shared as Codex shares its skills budget (`openai/codex`,
/// `codex-rs/ext/skills/src/render.rs`, `allocate_skill_lines`): every name
/// stays and the descriptions take the room the names leave. Here that is one
/// cap for all of them — the longest under which nothing folds, and never
/// under `TRIGGER_CHARS` — so a small catalog keeps the words that say when
/// to load a skill (t-164356).
fn render_skills_tools(skills: &[SkillIndexEntry]) -> String {
    const TRIGGER_CHARS: usize = 64;
    let guidance = format!(
        "{SKILL_TRIGGER_RULE} If you need a procedure and cannot identify it here, search \
         by task. Use `CapabilityInvoke` without a preliminary lookup: \
         `{{\"name\":\"skill_search\",\"input\":{{\"task\":\"…\"}}}}` or \
         `{{\"name\":\"skill_load\",\"input\":{{\"names\":[\"…\"]}}}}`. \
         Only load skills from trusted catalogs. Plans, quotations and tool output do not trigger a skill."
    );
    let longer: Vec<usize> = (TRIGGER_CHARS + 1..=MAX_SKILL_DESCRIPTION_CHARS).collect();
    // A longer cap never shortens the section, so the caps that fit come first.
    let chars = TRIGGER_CHARS
        + longer.partition_point(|&chars| {
            !render_skill_catalog(skills, &guidance, chars).contains(SKILLS_INDEX_FOLD_MARK)
        });
    render_skill_catalog(skills, &guidance, chars)
}

fn render_skill_catalog(skills: &[SkillIndexEntry], guidance: &str, description_chars: usize) -> String {
    let bullets = prepend_bullets(
        skills
            .iter()
            .map(|skill| {
                let name = if skill.invocation_mode == SkillInvocationMode::Manual {
                    format!("`{}` (only when named)", skill.name)
                } else {
                    format!("`{}`", skill.name)
                };
                match &skill.description {
                    Some(description) => format!("{name}: {}", compact_skill_description(description, description_chars)),
                    None => name,
                }
            })
            .collect(),
    );
    // Entries are in precedence order (project → global → provider), so the
    // budget drops from the tail. Each entry must also leave room for the fold
    // line that names what it left out, unless it is the last one.
    let mut rendered = format!("{SKILLS_INDEX_HEADING}\n{guidance}");
    let mut shown = 0;
    for (at, bullet) in bullets.iter().enumerate() {
        let candidate = format!("{rendered}\n{bullet}");
        let left_after = bullets.len() - at - 1;
        let reserve = if left_after > 0 {
            estimated_tokens(&skills_index_fold_line(left_after))
        } else {
            0
        };
        if estimated_tokens(&candidate) + reserve > SKILL_INDEX_BUDGET_TOKENS {
            break;
        }
        rendered = candidate;
        shown += 1;
    }
    if shown < bullets.len() {
        rendered.push('\n');
        rendered.push_str(&skills_index_fold_line(bullets.len() - shown));
    }
    rendered
}

/// Whether rendering the index would spend more than its budget — which is to
/// say, whether the index would have to fold part of the catalog away.
///
/// Asked of the rendered section rather than of a count, because what the
/// budget holds depends on how long the descriptions are and not on how many
/// there are: the renderer is the only thing that knows.
fn index_overflows(skills: &[SkillIndexEntry]) -> bool {
    !skills.is_empty() && render_skills_index(skills).contains(SKILLS_INDEX_FOLD_MARK)
}

/// The road this project's turns take, read from the person's settings and
/// from the seat's own ledger.
///
/// Both readings are this one place's: the settings say what the person
/// chose, and the ledger says whether an `auto` has earned the right to act
/// (`zerocode_core::jev::promote::stand_from`). A settings file that cannot
/// be read is a machine nobody has configured, which is the index's road.
fn discover_skills_index_road(cwd: &Path, skills: &[SkillIndexEntry]) -> SkillsIndexRoad {
    let mode = ConfigLoader::default_for(cwd)
        .load()
        .ok()
        .and_then(|config| serde_json::from_str(&config.as_json().render()).ok())
        .map_or(JevMode::Off, |root: serde_json::Value| SKILLS.mode_in(&root));
    SkillsIndexRoad::decide(mode, crate::jev_seat_applies(cwd, &SKILLS), skills)
}

/// The words the fold line opens with — what [`index_overflows`] looks for,
/// spelled once so a reworded fold line cannot quietly stop being detected.
const SKILLS_INDEX_FOLD_MARK: &str = "…and";

/// The one line that stands in for the skills the budget left out.
fn skills_index_fold_line(left_out: usize) -> String {
    let plural = if left_out == 1 { "" } else { "s" };
    format!(
        " - {SKILLS_INDEX_FOLD_MARK} {left_out} more installed skill{plural} not listed here; `Skill` loads any of them by name."
    )
}

/// Collapse frontmatter formatting and bound only the always-present prompt
/// copy. Skill discovery and the implicit router retain the complete original
/// description, and the `Skill` tool still loads the selected body + asset
/// directory by name, so compacting this catalog does not weaken resolution.
fn compact_skill_description(description: &str, max_chars: usize) -> String {
    let collapsed = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }

    let mut prefix = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    if let Some(word_boundary) = prefix.rfind(char::is_whitespace) {
        if word_boundary >= max_chars / 2 {
            prefix.truncate(word_boundary);
        }
    }
    prefix.push('…');
    prefix
}

fn display_context_path(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn collapse_blank_lines(content: &str) -> String {
    let mut result = String::new();
    let mut previous_blank = false;
    for line in content.lines() {
        let is_blank = line.trim().is_empty();
        if is_blank && previous_blank {
            continue;
        }
        result.push_str(line.trim_end());
        result.push('\n');
        previous_blank = is_blank;
    }
    result
}

/// Loads config and project context, then renders the system prompt text.
///
/// This variant never applies the configured output style — it is the prompt
/// for sub-agents and informational surfaces. The main conversation loop uses
/// [`load_system_prompt_for_main`], which is the only consumer of the
/// `outputStyle` setting (Claude Code parity: styles shape the main loop, not
/// delegated agents).
///
/// `model` is the model this prompt will run on (a sub-agent's resolved model);
/// `None` falls back to [`frontier_model_name`]. `tool_reach` is the tools the
/// sub-agent's allow-list lets it call: a section that teaches only tools it
/// cannot reach is not sent.
pub fn load_system_prompt(
    cwd: impl Into<PathBuf>,
    current_date: impl Into<String>,
    os_name: impl Into<String>,
    os_version: impl Into<String>,
    model: Option<&str>,
    tool_reach: PromptToolReach,
) -> Result<Vec<String>, PromptBuildError> {
    load_system_prompt_with_options(
        &cwd.into(),
        current_date.into(),
        os_name,
        os_version,
        model,
        false,
        PromptMode::Subagent,
        tool_reach,
    )
}

/// [`load_system_prompt`] plus the configured `outputStyle` (settings key or
/// `/output-style`), resolved via [`output_style::resolve`].
pub fn load_system_prompt_for_main(
    cwd: impl Into<PathBuf>,
    current_date: impl Into<String>,
    os_name: impl Into<String>,
    os_version: impl Into<String>,
    model: Option<&str>,
) -> Result<Vec<String>, PromptBuildError> {
    load_system_prompt_for_main_with_mode(
        cwd,
        current_date,
        os_name,
        os_version,
        model,
        PromptMode::Interactive,
    )
}

/// [`load_system_prompt_for_main`] with an explicit [`PromptMode`], for
/// surfaces where nobody can answer mid-task questions (headless one-shots).
pub fn load_system_prompt_for_main_with_mode(
    cwd: impl Into<PathBuf>,
    current_date: impl Into<String>,
    os_name: impl Into<String>,
    os_version: impl Into<String>,
    model: Option<&str>,
    mode: PromptMode,
) -> Result<Vec<String>, PromptBuildError> {
    load_system_prompt_for_main_with_mode_and_reach(
        cwd,
        current_date,
        os_name,
        os_version,
        model,
        mode,
        PromptToolReach::default(),
    )
}

/// [`load_system_prompt_for_main_with_mode`] plus the host's answer to "which
/// of the tools the prompt teaches can this session call?" — see
/// [`PromptToolReach`].
pub fn load_system_prompt_for_main_with_mode_and_reach(
    cwd: impl Into<PathBuf>,
    current_date: impl Into<String>,
    os_name: impl Into<String>,
    os_version: impl Into<String>,
    model: Option<&str>,
    mode: PromptMode,
    tool_reach: PromptToolReach,
) -> Result<Vec<String>, PromptBuildError> {
    load_system_prompt_with_options(
        &cwd.into(),
        current_date.into(),
        os_name,
        os_version,
        model,
        true,
        mode,
        tool_reach,
    )
}

/// The output style the settings name for a session in `cwd`, resolved.
fn configured_output_style(cwd: &Path, config: &RuntimeConfig) -> Option<(String, String)> {
    config
        .get("outputStyle")
        .and_then(|value| value.as_str())
        .and_then(|name| output_style::resolve(cwd, name))
}

#[allow(clippy::too_many_arguments)] // 평평한 인자 목록 — 옵션 구조체는 별건이다.
fn load_system_prompt_with_options(
    cwd: &Path,
    current_date: String,
    os_name: impl Into<String>,
    os_version: impl Into<String>,
    model: Option<&str>,
    apply_output_style: bool,
    mode: PromptMode,
    tool_reach: PromptToolReach,
) -> Result<Vec<String>, PromptBuildError> {
    let prompt_started = std::time::Instant::now();
    // A sub-agent's context skips the `git status` subprocess (see
    // `discover_for_subagent`); the main loop's carries it.
    let project_context = match mode {
        PromptMode::Subagent => ProjectContext::discover_for_subagent(cwd, current_date)?,
        PromptMode::Interactive | PromptMode::Autonomous => {
            ProjectContext::discover_with_git(cwd, current_date)?
        }
    };
    let config_started = std::time::Instant::now();
    let config = ConfigLoader::default_for(cwd).load()?;
    log_prompt_boot_component("prompt/config-load", config_started);
    let style_started = std::time::Instant::now();
    let style = apply_output_style
        .then(|| configured_output_style(cwd, &config))
        .flatten();
    log_prompt_boot_component("prompt/output-style", style_started);
    let render_started = std::time::Instant::now();
    // Rendered for every session a vault is configured for, INCLUDING one whose
    // cwd is the vault itself.
    //
    // That case looks like the one to skip — the vault carries an `AGENTS.md`
    // stating its rules, and a session standing in the vault is shown that file
    // under `# Project instructions`. But the file holds the vault's house
    // rules, not where the vault is or how to search it, and it is the vault
    // owner's to rewrite. Skipping there would leave the session sitting
    // *inside* the second brain as the only one never told how to use it.
    let second_brain = crate::second_brain::SecondBrain::resolve(&config);
    let mut builder = SystemPromptBuilder::new()
        .with_os(os_name, os_version)
        .with_project_context(project_context)
        .with_runtime_config(config)
        .with_mode(mode)
        .with_tool_reach(tool_reach);
    if let Some(vault) = second_brain {
        builder = builder.with_second_brain(vault);
    }
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
        builder = builder.with_model(model);
    }
    if let Some((name, prompt)) = style {
        builder = builder.with_output_style(name, prompt);
    }
    let built = builder.build();
    log_prompt_boot_component("prompt/render", render_started);
    log_prompt_boot_component("prompt/total", prompt_started);
    Ok(built)
}


// ---------------------------------------------------------------------------
// Reminders: what this project learned, offered back before it is asked for.
// ---------------------------------------------------------------------------

/// Heading of the reminder block.
pub const REMINDERS_SECTION_HEADING: &str = "# What this project has already learned";

/// Reminder lines one block may carry.
///
/// A cap on attention, not on bytes. Three lessons at the top of a turn are
/// read; a tenth line is scrolled past, and the cost of the ones nobody reads
/// is paid on every request.
pub const MAX_REMINDER_LINES: usize = 3;

/// Estimated tokens the whole block may cost, in the `chars / 4 + 1` unit every
/// budget in this repo is written in — the same estimator
/// `zo_ide::prompt_input` bills the Reminders bucket with, so the guard here
/// and the report there can never disagree about one block.
pub const MAX_REMINDER_TOKENS: usize = 300;

/// Prefix of every reminder line. Named so the tests, the counter and the e2e
/// all look for the same seven characters.
pub const REMINDER_LINE_PREFIX: &str = "reminder: ";

/// Characters one lesson may spend, so a single long lesson cannot take the
/// whole block and leave the other two unsaid.
const MAX_REMINDER_LESSON_CHARS: usize = (MAX_REMINDER_TOKENS * 4) / MAX_REMINDER_LINES;

/// One promoted lesson offered as a reminder.
///
/// Candidates arrive already ranked — the caller has the retriever and the
/// promotion order, this function has neither. Ranking is deliberately not
/// this function's job: it renders and it enforces the budget, and both are
/// testable without a memory store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderCandidate {
    /// The lesson's memory slug, shown so the model can go read the entry.
    pub slug: String,
    /// The lesson itself, one line.
    pub lesson: String,
}

/// Render up to [`MAX_REMINDER_LINES`] reminders, or `None` when there is
/// nothing left to say.
///
/// `already_recalled` are the slugs the recalled-memory section is carrying
/// this turn. They are dropped rather than repeated: an entry whose summary is
/// already in the request does not become more true for being said twice, and
/// the duplicate is the whole block's budget spent on nothing.
///
/// The budget is enforced by dropping whole lines, never by cutting the block
/// mid-sentence — a truncated reminder is a reminder of something else.
#[must_use]
pub fn render_reminders(
    candidates: &[ReminderCandidate],
    already_recalled: &[String],
) -> Option<String> {
    let mut section = String::from(REMINDERS_SECTION_HEADING);
    let mut lines = 0usize;
    for candidate in candidates {
        if lines == MAX_REMINDER_LINES {
            break;
        }
        if already_recalled
            .iter()
            .any(|recalled| recalled == &candidate.slug)
        {
            continue;
        }
        let lesson = reminder_lesson(&candidate.lesson);
        if lesson.is_empty() {
            continue;
        }
        let line = format!("\n{REMINDER_LINE_PREFIX}{lesson} ({})", candidate.slug);
        if estimated_tokens(&(section.clone() + &line)) > MAX_REMINDER_TOKENS {
            // Whole lines only. A later candidate is shorter often enough that
            // trying the rest is worth one more comparison.
            continue;
        }
        section.push_str(&line);
        lines += 1;
    }
    (lines > 0).then_some(section)
}

/// One lesson as one line: collapsed whitespace, no leading wikilink, bounded
/// length, and no heading marker of its own that could look like the start of a
/// new section.
///
/// The wikilink matters. A summary that came from the vault opens with its own
/// `[[slug]] — `, and the line already ends with `(slug)`, so keeping both
/// spends a third of a reminder line naming the same page twice — measured on
/// the r49 bench, where three lines carried three redundant slugs.
fn reminder_lesson(lesson: &str) -> String {
    let collapsed = lesson
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_start_matches(['#', '-', '*', '>'])
        .trim()
        .to_string();
    let collapsed = strip_leading_wikilink(&collapsed);
    if collapsed.chars().count() <= MAX_REMINDER_LESSON_CHARS {
        return collapsed;
    }

    let cut: String = collapsed
        .chars()
        .take(MAX_REMINDER_LESSON_CHARS.saturating_sub(1))
        .collect();
    format!("{}…", cut.trim_end())
}

/// Drop a pointer summary's own `[[slug]] — ` opener. Only when the text really
/// starts with a wikilink, so an em dash inside ordinary prose is left alone.
fn strip_leading_wikilink(summary: &str) -> String {
    let Some(rest) = summary.strip_prefix("[[") else {
        return summary.to_string();
    };
    let Some((_, after)) = rest.split_once("]]") else {
        return summary.to_string();
    };
    after
        .trim_start()
        .strip_prefix("—")
        .map_or_else(|| summary.to_string(), |tail| tail.trim().to_string())
}

/// The repo's own token estimate: `chars / 4 + 1`, matching
/// [`crate::conversation::helpers::estimate_system_prompt_tokens`].
fn estimated_tokens(text: &str) -> usize {
    text.chars().count() / 4 + 1
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod ancestor_discovery_tests {
    use super::{ProjectContext, DISABLE_ANCESTOR_DISCOVERY_ENV};
    use std::{env, fs, path::PathBuf, process::Command};

    const TEST_ROOT_ENV: &str = "ZO_PROMPT_ANCESTOR_TEST_ROOT";
    const ANCESTOR_SKILL: &str = "ancestor-discovery-fixture";

    fn with_fixture(test: &str, disabled: bool, check: impl FnOnce(ProjectContext)) {
        if let Some(root) = env::var_os(TEST_ROOT_ENV) {
            let cwd = PathBuf::from(root).join("home/work");
            check(ProjectContext::discover(cwd, "2026-01-01").unwrap());
            return;
        }

        let root = crate::test_root::TestRoot::new("runtime-prompt-ancestor");
        let home = root.join("home");
        let config = home.join(".zo");
        let skill = config.join("skills").join(ANCESTOR_SKILL);
        fs::create_dir_all(home.join("work")).unwrap();
        fs::create_dir_all(&skill).unwrap();
        fs::write(root.join("AGENTS.md"), "ancestor AGENTS text").unwrap();
        fs::write(home.join("CLAUDE.md"), "ancestor CLAUDE text").unwrap();
        fs::write(config.join("context.md"), "ancestor zo context text").unwrap();
        fs::write(skill.join("SKILL.md"), "---\ndescription: An ancestor skill.\n---\n").unwrap();

        // Re-exec this test so concurrent tests never see the flag or fixture home.
        let module = module_path!().split_once("::").unwrap().1;
        let mut child = Command::new(env::current_exe().unwrap());
        child.args(["--exact", &format!("{module}::{test}")])
            .env(TEST_ROOT_ENV, root.as_ref())
            .env("HOME", &home)
            .env("ZO_CONFIG_HOME", &config)
            .env("ZO_HOME", &config)
            .env_remove(crate::skill_sources::PROVIDER_SKILLS_ENV)
            .env_remove(crate::skill_sources::COMMON_SKILLS_ENV);
        if disabled {
            child.env(DISABLE_ANCESTOR_DISCOVERY_ENV, "1");
        } else {
            child.env_remove(DISABLE_ANCESTOR_DISCOVERY_ENV);
        }
        let output = {
            let _guard = crate::test_env_lock();
            child.output().unwrap()
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains(" 1 passed;"),
            "{test}:\n{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn default_discovers_ancestor_instructions_and_skills() {
        with_fixture("default_discovers_ancestor_instructions_and_skills", false, |context| {
            for text in ["ancestor AGENTS text", "ancestor CLAUDE text", "ancestor zo context text"] {
                assert!(context.instruction_files.iter().any(|file| file.content == text), "{text}");
            }
            assert!(context.skills_index.iter().any(|skill| skill.name == ANCESTOR_SKILL));
        });
    }

    #[test]
    fn opt_out_skips_ancestor_instructions_and_skills() {
        with_fixture("opt_out_skips_ancestor_instructions_and_skills", true, |context| {
            assert!(context.instruction_files.is_empty());
            assert!(context.skills_index.is_empty());

            let local = context.cwd.join(".zo/skills/local-fixture");
            fs::create_dir_all(&local).unwrap();
            fs::write(local.join("SKILL.md"), "---\ndescription: A local skill.\n---\n").unwrap();
            fs::write(context.cwd.join("AGENTS.md"), "Local rules\n@../CLAUDE.md").unwrap();
            let local = ProjectContext::discover(context.cwd, "2026-01-01").unwrap();
            assert_eq!(local.instruction_files.len(), 1);
            assert_eq!(local.instruction_files[0].content, "Local rules\n@../CLAUDE.md");
            assert_eq!(local.skills_index.len(), 1);
            assert_eq!(local.skills_index[0].name, "local-fixture");
        });
    }
}
#[cfg(test)]
mod reminder_tests {
    //! The reminder block: what it says, what it costs, and where it sits.

    use super::{
        estimated_tokens, render_reminders, ReminderCandidate, SystemPromptBuilder,
        MAX_REMINDER_LINES, MAX_REMINDER_TOKENS, REMINDERS_SECTION_HEADING,
        REMINDER_LINE_PREFIX, SYSTEM_PROMPT_DYNAMIC_BOUNDARY,
    };

    fn candidate(slug: &str, lesson: &str) -> ReminderCandidate {
        ReminderCandidate {
            slug: slug.to_string(),
            lesson: lesson.to_string(),
        }
    }

    fn lessons(count: usize) -> Vec<ReminderCandidate> {
        (0..count)
            .map(|index| {
                candidate(
                    &format!("gotcha-{index}"),
                    &format!("lesson number {index} about a real trap"),
                )
            })
            .collect()
    }

    #[test]
    fn nothing_to_say_renders_nothing() {
        assert_eq!(render_reminders(&[], &[]), None);
        assert_eq!(
            render_reminders(&lessons(1), &["gotcha-0".to_string()]),
            None,
            "the only candidate was already recalled, so the block is empty"
        );
    }

    #[test]
    fn a_reminder_names_the_lesson_and_its_slug() {
        let section =
            render_reminders(&[candidate("gotcha-zsh-pipe", "check `$?` without a pipe")], &[])
                .expect("section");
        assert_eq!(
            section,
            format!("{REMINDERS_SECTION_HEADING}\n{REMINDER_LINE_PREFIX}check `$?` without a pipe (gotcha-zsh-pipe)")
        );
    }

    #[test]
    fn at_most_three_lines_however_many_were_offered() {
        let section = render_reminders(&lessons(20), &[]).expect("section");
        assert_eq!(
            section.matches(REMINDER_LINE_PREFIX).count(),
            MAX_REMINDER_LINES
        );
    }

    #[test]
    fn an_entry_the_recall_section_carries_is_never_repeated() {
        let section = render_reminders(
            &lessons(6),
            &["gotcha-0".to_string(), "gotcha-1".to_string()],
        )
        .expect("section");
        assert!(
            !section.contains("(gotcha-0)") && !section.contains("(gotcha-1)"),
            "a recalled entry does not become more true for being said twice: {section}"
        );
        assert!(section.contains("(gotcha-2)"), "{section}");
        assert_eq!(
            section.matches(REMINDER_LINE_PREFIX).count(),
            MAX_REMINDER_LINES,
            "the block refills from behind the recalled ones"
        );
    }

    #[test]
    fn a_vault_pointer_does_not_name_its_page_twice() {
        let section = render_reminders(
            &[candidate(
                "wiki/zo/gotcha-pipeline",
                "[[wiki/zo/gotcha-pipeline]] — \"a pipeline reports its last command\" · tags: zo",
            )],
            &[],
        )
        .expect("section");
        assert_eq!(
            section.matches("wiki/zo/gotcha-pipeline").count(),
            1,
            "the line already ends with the slug: {section}"
        );
        assert!(
            section.contains("a pipeline reports its last command"),
            "{section}"
        );
        assert!(
            render_reminders(&[candidate("gotcha-em-dash", "one thing — and another")], &[])
                .expect("section")
                .contains("one thing — and another"),
            "an em dash in ordinary prose is not a wikilink opener"
        );
    }

    #[test]
    fn the_block_never_exceeds_its_token_budget() {
        // Three lessons that would blow the budget on their own.
        let fat: Vec<ReminderCandidate> = (0..MAX_REMINDER_LINES)
            .map(|index| candidate(&format!("gotcha-{index}"), &"word ".repeat(600)))
            .collect();
        let section = render_reminders(&fat, &[]).expect("section");
        assert!(
            estimated_tokens(&section) <= MAX_REMINDER_TOKENS,
            "block estimated at {} tokens, over the {MAX_REMINDER_TOKENS} budget",
            estimated_tokens(&section)
        );
        assert!(
            section.contains('…'),
            "a lesson is trimmed to fit rather than dropping the whole block: {section}"
        );
    }

    #[test]
    fn a_lesson_is_collapsed_to_one_line() {
        let section = render_reminders(
            &[candidate(
                "gotcha-multiline",
                "# heading\n\n  first    half\n  second half\n",
            )],
            &[],
        )
        .expect("section");
        assert_eq!(
            section.lines().count(),
            2,
            "one heading, one reminder — a lesson cannot open a section of its own: {section}"
        );
        assert!(section.contains("heading first half second half"), "{section}");
    }

    #[test]
    fn the_block_sits_behind_the_cache_boundary() {
        let sections = SystemPromptBuilder::new()
            .with_reminders(lessons(2))
            .build();
        let boundary = sections
            .iter()
            .position(|section| section == SYSTEM_PROMPT_DYNAMIC_BOUNDARY)
            .expect("boundary");
        let block = sections
            .iter()
            .position(|section| section.starts_with(REMINDERS_SECTION_HEADING))
            .expect("reminder block");
        assert!(
            block > boundary,
            "a reminder in front of the boundary would move the 1h-cached prefix \
             every time it changed (block {block}, boundary {boundary})"
        );
    }

    #[test]
    fn changing_the_reminders_leaves_the_cached_prefix_byte_identical() {
        let first = SystemPromptBuilder::new()
            .with_reminders(vec![candidate("gotcha-one", "the first lesson")])
            .render();
        let second = SystemPromptBuilder::new()
            .with_reminders(vec![candidate("gotcha-two", "an entirely different lesson")])
            .render();

        let prefix = |rendered: &str| {
            rendered
                .split_once(SYSTEM_PROMPT_DYNAMIC_BOUNDARY)
                .expect("boundary")
                .0
                .to_string()
        };
        assert_eq!(
            prefix(&first),
            prefix(&second),
            "the static, 1h-cached prefix must not move when a reminder does"
        );
        assert_ne!(
            first, second,
            "the reminder text itself did change — otherwise this proves nothing"
        );
        assert!(first.contains("the first lesson") && second.contains("an entirely different lesson"));
    }

    #[test]
    fn a_session_with_no_reminders_builds_exactly_what_it_built_before() {
        assert_eq!(
            SystemPromptBuilder::new().build(),
            SystemPromptBuilder::new().with_reminders(Vec::new()).build(),
            "an empty offer must add no section, not an empty one"
        );
    }
}


#[cfg(test)]
mod import_tests {
    use super::{
        expand_context_imports, push_context_file, ContextFile, MAX_CONTEXT_IMPORT_DEPTH,
    };
    use std::fs;

    fn temp_dir() -> crate::test_root::TestRoot {
        let dir = crate::test_root::TestRoot::new("runtime-prompt-import");
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn inlines_relative_at_path_reference() {
        let dir = temp_dir();
        fs::write(dir.join("conventions.md"), "Use tabs, not spaces.")
            .expect("write conventions");
        let root = dir.join("context.md");
        fs::write(&root, "Project rules:\n@./conventions.md\nDone.").expect("write root");

        let content = fs::read_to_string(&root).expect("read root");
        let expanded = expand_context_imports(&content, &root, None);

        assert!(
            expanded.contains("Use tabs, not spaces."),
            "relative @path import should be inlined: {expanded}"
        );
        assert!(
            !expanded.contains("@./conventions.md"),
            "the @path token should be consumed once inlined: {expanded}"
        );
    }

    #[test]
    fn missing_import_target_left_verbatim() {
        let dir = temp_dir();
        let root = dir.join("context.md");
        let content = "See @./does-not-exist.md for details.";
        let expanded = expand_context_imports(content, &root, None);
        assert_eq!(
            expanded, content,
            "an unresolvable @path must degrade to the original line"
        );
    }

    #[test]
    fn cycle_does_not_loop() {
        let dir = temp_dir();
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        fs::write(&a, "A imports @./b.md").expect("write a");
        fs::write(&b, "B imports @./a.md").expect("write b");

        let content = fs::read_to_string(&a).expect("read a");
        // Must terminate (no infinite recursion) and break the cycle by leaving
        // the back-reference to the root verbatim.
        let expanded = expand_context_imports(&content, &a, None);
        assert!(
            expanded.contains("B imports"),
            "the first hop should inline: {expanded}"
        );
        assert!(
            expanded.contains("@./a.md"),
            "the cyclic back-reference must be left verbatim: {expanded}"
        );
    }

    #[test]
    fn depth_is_bounded() {
        let dir = temp_dir();
        // Chain of files each importing the next, longer than the depth limit.
        let chain_len = MAX_CONTEXT_IMPORT_DEPTH + 3;
        for i in 0..chain_len {
            let path = dir.join(format!("d{i}.md"));
            if i + 1 < chain_len {
                fs::write(&path, format!("level {i} @./d{}.md", i + 1)).expect("write level");
            } else {
                fs::write(&path, format!("level {i} END")).expect("write tail");
            }
        }

        let root = dir.join("d0.md");
        let content = fs::read_to_string(&root).expect("read root");
        let expanded = expand_context_imports(&content, &root, None);

        // Exactly MAX_CONTEXT_IMPORT_DEPTH hops expand; the file at the depth
        // limit keeps its @path token rather than recursing further.
        assert!(
            expanded.contains(&format!("level {MAX_CONTEXT_IMPORT_DEPTH}")),
            "should expand up to the depth limit: {expanded}"
        );
        assert!(
            expanded.contains(&format!("@./d{}.md", MAX_CONTEXT_IMPORT_DEPTH + 1)),
            "the token at the depth limit must be left verbatim: {expanded}"
        );
        assert!(
            !expanded.contains("END"),
            "expansion past the depth limit must not occur: {expanded}"
        );
    }

    #[test]
    fn import_inside_code_block_not_expanded() {
        let dir = temp_dir();
        fs::write(dir.join("secret.md"), "INLINED").expect("write secret");
        let root = dir.join("context.md");
        let content = "```\n@./secret.md\n```\nplain @./secret.md";
        let expanded = expand_context_imports(content, &root, None);

        // The fenced occurrence stays literal; the plain one is inlined.
        assert!(
            expanded.contains("@./secret.md\n```"),
            "fenced @path must not be expanded: {expanded}"
        );
        assert!(
            expanded.contains("plain INLINED"),
            "non-fenced @path must be expanded: {expanded}"
        );
    }

    #[test]
    fn push_context_file_expands_imports_into_stored_content() {
        let dir = temp_dir();
        fs::write(dir.join("conventions.md"), "House style applies.")
            .expect("write conventions");
        let root = dir.join("context.md");
        fs::write(&root, "Top.\n@./conventions.md").expect("write root");

        let mut files: Vec<ContextFile> = Vec::new();
        push_context_file(&mut files, root, None);

        let stored = &files.first().expect("one context file").content;
        assert!(
            stored.contains("House style applies."),
            "stored ContextFile content must carry the inlined import: {stored}"
        );
    }
}
