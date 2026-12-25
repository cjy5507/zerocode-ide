use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use core_types::tool_input::{parse_sent_json, parse_tool_arguments};
use core_types::tool_names::{
    handler_call, input_from_wire, tool_key, wire_tool_name, CoreTool, APPLY_PATCH, CAPABILITY_INVOKE,
};
use serde_json::Value;
use zerocode_core::shell_rule::kill::KillVerdict;

use crate::apply_patch::{parse_patch, PatchOperation};
use crate::config::RuntimePermissionRuleConfig;
use crate::file_ops::glob_roots;
use crate::skill_rank::normalise_skill_name;
use crate::{BuiltinSubagentProfile, SkillRange};

pub use core_types::PermissionMode;

mod files;
mod shell;

/// Hook-provided override applied before standard permission evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionOverride {
    Allow,
    Deny,
    Ask,
}

/// Additional permission context supplied by hooks or higher-level orchestration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionContext {
    override_decision: Option<PermissionOverride>,
    override_reason: Option<String>,
}

impl PermissionContext {
    #[must_use]
    pub fn new(
        override_decision: Option<PermissionOverride>,
        override_reason: Option<String>,
    ) -> Self {
        Self {
            override_decision,
            override_reason,
        }
    }

    #[must_use]
    pub fn override_decision(&self) -> Option<PermissionOverride> {
        self.override_decision
    }

    #[must_use]
    pub fn override_reason(&self) -> Option<&str> {
        self.override_reason.as_deref()
    }
}

/// Full authorization request presented to a permission prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    pub tool_name: String,
    pub input: String,
    pub current_mode: PermissionMode,
    pub required_mode: PermissionMode,
    /// What the *prompt* says: a request addressed to the user, in house voice.
    /// Never denial wording — an approval dialog that reads "this was denied,
    /// do not retry" is self-contradictory (it asked the user to approve).
    pub reason: Option<String>,
    /// Model-facing wording used if this request ends in a denial (the user
    /// answers "no", or no prompter exists). Deliberately separate from
    /// [`Self::reason`]: a denial is deterministic and must tell the model not
    /// to retry, which is exactly the wrong thing to show while still asking.
    /// `None` = reuse `reason` (the ask-rule / hook cases, where one wording
    /// serves both).
    pub deny_reason: Option<String>,
    /// Only a person may answer it, and only for this call (t-80732): the
    /// prompt offers no lasting allow, and a front-end that decides in a
    /// person's absence refuses it instead of approving it.
    pub person_only: bool,
}

/// User-facing decision returned by a [`PermissionPrompter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionPromptDecision {
    Allow,
    Deny { reason: String },
}

/// Prompting interface used when policy requires interactive approval.
pub trait PermissionPrompter {
    fn decide(&mut self, request: &PermissionRequest) -> PermissionPromptDecision;
}

/// Final authorization result after evaluating static rules and prompts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionOutcome {
    Allow,
    Deny { reason: String },
}

/// Why a host holds a turn read-only below the session's own mode: an
/// unattended `/goal` or `/loop` turn (t-117004). A call the hold refuses
/// names the hold and the way past it, never the session's permission mode —
/// the person chose that mode already, and `/permissions` does not lift a
/// hold the next unattended turn puts back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyHold {
    /// A `/goal` or `/loop` run started without `--allow-writes`.
    RunWithoutAllowWrites,
    /// A goal's plan turn, which only plans: read-only with any flags, but for
    /// the `TodoWrite` the plan is written with, which keeps the session's mode.
    GoalPlanTurn,
}

impl ReadOnlyHold {
    const ALL: [Self; 2] = [Self::RunWithoutAllowWrites, Self::GoalPlanTurn];

    /// The refusal's words that name this hold, by which [`Self::named_in`]
    /// tells it again from the refusal alone.
    const fn cause(self) -> &'static str {
        match self {
            Self::RunWithoutAllowWrites => {
                "This block comes from this unattended /goal or /loop run, which was started \
                 without --allow-writes and so runs read-only"
            }
            Self::GoalPlanTurn => {
                "This block comes from this unattended goal's plan turn, which only plans and \
                 so runs read-only with any flags, TodoWrite apart"
            }
        }
    }

    /// The hold a refusal's words name, if any.
    #[must_use]
    pub fn named_in(reason: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|hold| reason.contains(hold.cause()))
    }

    /// Whether the held turn still calls `tool_name` under the session's own
    /// mode: a plan turn's `TodoWrite`, which is what the turn is for.
    fn lets_through(self, tool_name: &str) -> bool {
        self == Self::GoalPlanTurn
            && crate::todo_progress::PLAN_WRITING_TOOLS.contains(&tool_name)
    }

    /// What the model reads after the audit sentence: the hold, that the
    /// session's `base` mode is not the cause, and what to do instead.
    fn for_the_model(self, base: PermissionMode) -> String {
        let instead = match self {
            Self::RunWithoutAllowWrites => {
                "Starting the run again with --allow-writes lets its turns use the session's own \
                 mode. Do not retry this call in this run: continue with read-only tools, or end \
                 the turn saying the run needs --allow-writes."
            }
            Self::GoalPlanTurn => {
                "Do not retry this call in this turn: write the plan with TodoWrite and leave the \
                 work to the goal's next turns."
            }
        };
        format!(
            " {} — not from the session's {} permission mode, so do not ask the user to change \
             permissions. {instead}",
            self.cause(),
            base.as_str()
        )
    }

    /// The one line the person sees for the first call the hold refuses.
    #[must_use]
    pub fn skipped_line(self, tool_name: &str, required: &str) -> String {
        match self {
            Self::RunWithoutAllowWrites => format!(
                "read-only /goal \u{00b7} /loop run skipped '{tool_name}' (needs {required}) \
                 \u{00b7} restart it with --allow-writes"
            ),
            Self::GoalPlanTurn => format!(
                "read-only goal plan turn skipped '{tool_name}' (needs {required}) \u{00b7} a \
                 plan turn only plans"
            ),
        }
    }

    /// The sentence a repeated refusal of the same class ends with.
    #[must_use]
    pub const fn on_repeat(self) -> &'static str {
        match self {
            Self::RunWithoutAllowWrites => {
                "This /goal or /loop run is read-only because it was started without \
                 --allow-writes: do not ask the user to change permissions."
            }
            Self::GoalPlanTurn => {
                "A goal's plan turn is read-only: do not ask the user to change permissions."
            }
        }
    }
}

/// A refusal of a PLAN/VERIFY phase, told again from its words
/// (t-132606). The phase runs read-only and delegates nothing whatever the
/// session's mode, in a held turn too, so — as with a [`ReadOnlyHold`] — no
/// permission change lifts it: neither a repeat of the refusal nor the
/// person's line may send anyone to change permissions or to `/permissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhaseRefusal {
    /// A call the phase's read-only mode does not run
    /// ([`PermissionPolicy::begin_phase_clamp`]).
    ReadOnly,
    /// A delegating tool the phase forbids outright
    /// ([`PermissionPolicy::begin_phase_tool_block`]).
    Delegation,
}

impl PhaseRefusal {
    const ALL: [Self; 2] = [Self::ReadOnly, Self::Delegation];

    /// The refusal's words that name the phase, by which [`Self::named_in`]
    /// tells it again from the refusal alone.
    const fn cause(self) -> &'static str {
        match self {
            Self::ReadOnly => {
                "This block comes from the architect PLAN/VERIFY phase, which runs read-only by \
                 design"
            }
            Self::Delegation => {
                "Permission audit: this is a phase restriction, NOT the session permission mode"
            }
        }
    }

    /// The phase refusal a refusal's words name, if any.
    #[must_use]
    pub(crate) fn named_in(reason: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|refusal| reason.contains(refusal.cause()))
    }

    /// The one line the person sees for the first call the phase's read-only
    /// mode refuses. A delegation the phase blocks keeps its warning line,
    /// without the `/permissions` hint.
    #[must_use]
    pub(crate) fn skipped_line(tool_name: &str, required: &str) -> String {
        format!(
            "read-only PLAN/VERIFY phase skipped '{tool_name}' (needs {required}) \u{00b7} the \
             phase only reads"
        )
    }

    /// The sentence a repeated refusal of the same class ends with.
    #[must_use]
    pub(crate) const fn on_repeat(self) -> &'static str {
        match self {
            Self::ReadOnly => {
                "The architect PLAN/VERIFY phase runs read-only whatever the session permission \
                 mode is: finish this phase's plan/analysis output and do not ask the user to \
                 change permissions."
            }
            Self::Delegation => {
                "The architect PLAN/VERIFY phase delegates nothing whatever the session \
                 permission mode is: do the work inline and do not ask the user to change \
                 permissions."
            }
        }
    }
}

/// A [`ReadOnlyHold`] in force, with the session mode it holds below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeldMode {
    base: PermissionMode,
    hold: ReadOnlyHold,
}

/// Evaluates permission mode requirements plus allow/deny/ask rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPolicy {
    active_mode: PermissionMode,
    /// The session mode saved while a PLAN/VERIFY phase holds
    /// `active_mode` at read-only (see [`Self::begin_phase_clamp`]), whatever
    /// that mode is. Lets denial text name the phase instead of
    /// misattributing the restriction to the user's permission mode.
    phase_clamp_base: Option<PermissionMode>,
    /// The hold an unattended turn runs under and the session mode it holds
    /// below (see [`Self::begin_read_only_hold`]); `None` outside one.
    read_only_hold: Option<HeldMode>,
    /// Tools the active sub-turn phase forbids outright, regardless of mode or
    /// rules (see [`Self::begin_phase_tool_block`]).
    phase_blocked_tools: Vec<String>,
    tool_requirements: BTreeMap<String, PermissionMode>,
    /// The rules of the settings, or of the file of the agent that works here.
    rules: RuleSet,
    /// The rules of those the agent works for, each set with the folder its paths
    /// are read from ([`Self::with_rules_above`]).
    rules_above: Vec<(PathBuf, RuleSet)>,
    /// The folder the file tools read a path from ([`Self::folder`]).
    folder: Option<PathBuf>,
    /// Allow rules granted live this session via [`Self::grant_always`] that
    /// have not yet been persisted to a settings file. Drained by the host.
    newly_granted: Vec<String>,
    /// The folder the session's schedules are kept for
    /// ([`Self::with_schedule_workspace`]), which a schedule's card names.
    schedule_workspace: Option<std::path::PathBuf>,
}

impl PermissionPolicy {
    /// A policy for tools that read a path from the folder the process stands in.
    #[must_use]
    pub fn new(active_mode: PermissionMode) -> Self {
        Self::in_folder(active_mode, None)
    }

    /// A policy for tools that read a path from `folder`, or from the one the
    /// process stands in when they are given none. Its rules read theirs from
    /// there as well.
    #[must_use]
    pub fn in_folder(active_mode: PermissionMode, folder: Option<&Path>) -> Self {
        Self {
            active_mode,
            phase_clamp_base: None,
            read_only_hold: None,
            phase_blocked_tools: Vec::new(),
            tool_requirements: BTreeMap::new(),
            rules: RuleSet::default(),
            rules_above: Vec::new(),
            folder: folder.map(as_on_disk),
            newly_granted: Vec::new(),
            schedule_workspace: None,
        }
    }

    /// The folder the file tools read a path from.
    fn folder(&self) -> Cow<'_, Path> {
        let here = || std::env::current_dir().and_then(|folder| folder.canonicalize()).unwrap_or_default();
        self.folder.as_deref().map_or_else(|| Cow::Owned(here()), Cow::Borrowed)
    }

    /// Grant a durable "always allow" for `tool_name`, scoped to the request's
    /// subject (the exact command / path / url, else the whole input); only a
    /// call with no input at all grants the whole tool. The rule takes effect
    /// immediately for the rest of the session and is queued in
    /// [`Self::take_newly_granted`] for the host to persist to a settings file.
    /// Idempotent — duplicates are not re-added.
    pub fn grant_always(&mut self, tool_name: &str, input: &str) {
        let arguments = arguments_as_read(tool_name, input).unwrap_or_default();
        let rule_str = match subjects(&tool_key(tool_name), &arguments, input).named.first() {
            Some(subject) => format!("{tool_name}({})", escape_rule_subject(&literal_rule_content(subject))),
            None => tool_name.to_string(),
        };
        let rule = PermissionRule::parse(&rule_str).read_from(&self.folder());
        if !self.rules.allow.contains(&rule) {
            self.rules.allow.push(rule);
        }
        if !self.newly_granted.contains(&rule_str) {
            self.newly_granted.push(rule_str);
        }
    }

    /// Drain the allow rules granted this session so the host can persist them.
    #[must_use]
    pub fn take_newly_granted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.newly_granted)
    }

    /// Add ephemeral allow rules for the duration of a scoped phase, returning
    /// an opaque grant the caller passes back to
    /// [`Self::remove_temporary_allow_rules`] to restore the prior rule set
    /// exactly. Rules already present are not duplicated nor recorded, so
    /// removal never strips a pre-existing grant. Unlike
    /// [`Self::grant_always`] these are NOT queued for persistence -- they are
    /// intentionally transient (a phase grant must never leak to disk).
    #[must_use]
    pub fn add_temporary_allow_rules(&mut self, specs: &[&str]) -> TemporaryAllowGrant {
        let mut added = Vec::new();
        for spec in specs {
            let rule = PermissionRule::parse(spec).read_from(&self.folder());
            if !self.rules.allow.contains(&rule) {
                self.rules.allow.push(rule.clone());
                added.push(rule);
            }
        }
        TemporaryAllowGrant(added)
    }

    /// Remove the allow rules recorded in `grant` (from
    /// [`Self::add_temporary_allow_rules`]), restoring the rule set to its prior
    /// state so a transient phase grant never leaks past the phase.
    pub fn remove_temporary_allow_rules(&mut self, grant: TemporaryAllowGrant) {
        // Consume the grant by value so a token cannot be removed twice; destructure
        // to take ownership of the recorded rules for the retain check.
        let TemporaryAllowGrant(rules) = grant;
        self.rules
            .allow
            .retain(|existing| !rules.contains(existing));
    }

    #[must_use]
    pub fn with_tool_requirement(
        mut self,
        tool_name: impl Into<String>,
        required_mode: PermissionMode,
    ) -> Self {
        self.tool_requirements
            .insert(tool_name.into(), required_mode);
        self
    }

    /// Upsert tool→required-mode requirements onto the live policy in place,
    /// preserving the active mode, rules, and session grants. Used to propagate
    /// MCP tools discovered AFTER startup: their annotation-derived requirement
    /// (e.g. `readOnlyHint` → [`PermissionMode::ReadOnly`]) must reach the policy,
    /// otherwise [`Self::required_mode_for`] falls back to `DangerFullAccess` and
    /// a read-only MCP tool (`context7`) is denied inside a `ReadOnly` PLAN/VERIFY
    /// sub-turn even though it only reads.
    pub fn set_tool_requirements(
        &mut self,
        requirements: impl IntoIterator<Item = (String, PermissionMode)>,
    ) {
        for (tool_name, required_mode) in requirements {
            self.tool_requirements.insert(tool_name, required_mode);
        }
    }

    /// The folder the session's schedules are kept for — the one whose
    /// sessions will open a schedule registered here — so the card a person
    /// approves names where the schedule runs, and not where this process
    /// happens to stand when it asks (a worktree it entered since).
    #[must_use]
    pub fn with_schedule_workspace(mut self, workspace: Option<std::path::PathBuf>) -> Self {
        self.schedule_workspace = workspace;
        self
    }

    /// The refusal for a schedule zo asks for or one it deletes — a call
    /// only a person may answer ([`crate::schedule_guard`]) — where the
    /// caller has nobody to ask at all: the enforcer a sub-agent's and a
    /// scheduled workflow's tools go through. `None` for every other call. A
    /// kill only a person may allow is refused on the shell tools' own road
    /// ([`crate::kill_guard::refused_where_nobody_can_ask`]).
    #[must_use]
    pub fn refused_with_nobody_to_ask(&self, tool_name: &str, input: &str) -> Option<String> {
        crate::schedule_guard::Act::of(tool_name, input).map(crate::schedule_guard::Act::nobody_to_ask)
    }

    /// Whether a grade was ever set for `tool_name`: one that has none is
    /// judged at the highest ([`Self::required_mode_for`]).
    #[must_use]
    pub fn has_tool_requirement(&self, tool_name: &str) -> bool {
        self.tool_requirements.contains_key(tool_name)
    }

    #[must_use]
    pub fn with_permission_rules(mut self, config: &RuntimePermissionRuleConfig) -> Self {
        let rules = RuleSet::read(config, &self.folder());
        self.rules = rules;
        self
    }

    /// The policy of an agent that works for others, with their rules: each set with
    /// the folder its paths are read from. What one of them refuses is refused here,
    /// and what it asks about is asked, whatever the agent's own rules say. What they
    /// allow is not handed on: how much an agent may do unasked is for its own file to
    /// say.
    ///
    /// An agent may work in a worktree of the project. To these rules a file in there
    /// is the project's own.
    #[must_use]
    pub fn with_rules_above(mut self, above: &[(PathBuf, RuntimePermissionRuleConfig)]) -> Self {
        let sets = above.iter().map(|(folder, config)| {
            let folder = as_on_disk(folder);
            let rules = RuleSet::read(config, &folder);
            (folder, rules)
        });
        self.rules_above = sets.filter(|(_, rules)| !rules.is_empty()).collect();
        self
    }

    #[must_use]
    pub fn active_mode(&self) -> PermissionMode {
        self.active_mode
    }

    /// Swap the active permission mode, returning the previous one.
    ///
    /// `authorize_with_context` reads `active_mode` live on every tool call, so
    /// a turn-local override takes effect immediately and is undone by restoring
    /// the returned value.
    pub fn set_active_mode(&mut self, mode: PermissionMode) -> PermissionMode {
        std::mem::replace(&mut self.active_mode, mode)
    }

    /// Swap in the read-only mode of a PLAN/VERIFY phase, remembering the
    /// session's mode, whatever it is, so every denial in the phase names the
    /// phase instead of telling the model to ask the user for a permission
    /// change no mode would grant there (t-132606). Returns the prior mode for
    /// [`Self::end_phase_clamp`].
    pub fn begin_phase_clamp(&mut self, mode: PermissionMode) -> PermissionMode {
        let saved = std::mem::replace(&mut self.active_mode, mode);
        self.phase_clamp_base = Some(saved);
        saved
    }

    /// Restore the pre-clamp mode saved by [`Self::begin_phase_clamp`].
    pub fn end_phase_clamp(&mut self, saved: PermissionMode) {
        self.active_mode = saved;
        self.phase_clamp_base = None;
    }

    /// Hold the active mode at read-only for `hold`'s reason (an unattended
    /// `/goal` or `/loop` turn), returning the mode
    /// [`Self::end_read_only_hold`] gives back. A session already read-only
    /// is not held: its refusals stay the session's own.
    pub fn begin_read_only_hold(&mut self, hold: ReadOnlyHold) -> PermissionMode {
        let saved = std::mem::replace(&mut self.active_mode, PermissionMode::ReadOnly);
        self.read_only_hold =
            (saved != PermissionMode::ReadOnly).then_some(HeldMode { base: saved, hold });
        saved
    }

    /// Give back the mode [`Self::begin_read_only_hold`] held below.
    pub fn end_read_only_hold(&mut self, saved: PermissionMode) {
        self.active_mode = saved;
        self.read_only_hold = None;
    }

    /// The mode a call to `tool_name` is judged under: the active mode, but
    /// the session's own for the tool a held turn keeps
    /// ([`ReadOnlyHold::lets_through`]).
    fn mode_for(&self, tool_name: &str) -> PermissionMode {
        match self.read_only_hold {
            Some(held) if held.hold.lets_through(tool_name) => held.base,
            _ => self.active_mode,
        }
    }

    /// Forbid `tools` outright for the duration of a sub-turn phase, returning
    /// the prior list for [`Self::end_phase_tool_block`] (so nested phases
    /// restore rather than clear).
    ///
    /// This is the phase's *execution* gate, and it exists because the
    /// alternative — dropping those tools from the advertised set for the leg —
    /// is paid for in prompt cache. Tool definitions sit in front of the
    /// messages, so a tool set that changes between two requests of the same
    /// conversation invalidates the whole prefix behind it: measured at 41% of
    /// one day's cache-write, every occurrence a fully cold re-read. Blocking at
    /// authorize time keeps the advertised set byte-identical all session while
    /// enforcing exactly the same rule, and the model learns the boundary from
    /// a refusal it can act on instead of from a silently missing tool.
    ///
    /// Mode-independent by design: the tools this blocks
    /// (`Agent`/`SpawnMultiAgent`/`Workflow`) only require `ReadOnly`, so the
    /// phase's read-only clamp does not stop them.
    pub fn begin_phase_tool_block(&mut self, tools: &[&str]) -> Vec<String> {
        std::mem::replace(
            &mut self.phase_blocked_tools,
            tools.iter().map(|tool| (*tool).to_string()).collect(),
        )
    }

    /// Restore the list saved by [`Self::begin_phase_tool_block`].
    pub fn end_phase_tool_block(&mut self, saved: Vec<String>) {
        self.phase_blocked_tools = saved;
    }

    /// The phase-block denial for `tool_name`, if the active phase forbids it.
    /// Case-insensitive: the registry accepts aliases that differ only in case,
    /// and a block that a rename of case could slip past would not be a block.
    fn phase_tool_block_reason(&self, tool_name: &str) -> Option<String> {
        self.phase_blocked_tools
            .iter()
            .any(|blocked| blocked.eq_ignore_ascii_case(tool_name))
            .then(|| {
                format!(
                    "tool '{shown}' is unavailable during this architect phase: the \
                     PLAN/VERIFY legs must reason for themselves and must not delegate. \
                     {cause} — do the work inline in this turn instead of spawning \
                     anything, and it becomes available again once the phase ends.",
                    shown = wire_tool_name(tool_name),
                    cause = PhaseRefusal::Delegation.cause(),
                )
            })
    }

    #[must_use]
    pub fn required_mode_for(&self, tool_name: &str) -> PermissionMode {
        self.tool_requirements
            .get(tool_name)
            .copied()
            .unwrap_or(PermissionMode::DangerFullAccess)
    }

    /// Input-aware refinement of [`Self::required_mode_for`]: a `bash`
    /// command the shared read-only classifier proves safe (`ls`,
    /// `grep`, …) only needs [`PermissionMode::ReadOnly`], so a read-only
    /// session can run it instead of hitting the static tool-level
    /// `DangerFullAccess` wall before the classifier is ever consulted.
    /// Every other tool, and any bash input without a provable command,
    /// keeps the static requirement.
    #[must_use]
    pub fn required_mode_for_input(&self, tool_name: &str, input: &str) -> PermissionMode {
        let base = self.required_mode_for(tool_name);
        if is_shell_tool(tool_name) && base == PermissionMode::DangerFullAccess {
            if let Some(command) = extract_bash_command(input) {
                return crate::bash_validation::required_mode_for_command(&command);
            }
        }
        base
    }

    /// The explicit `deny`-rule reason for `tool_name`/`input`, if any — the part
    /// of a permission decision that holds regardless of the active mode. An
    /// operator `deny` means "never — don't even prompt", so the enforcement
    /// layer consults this to keep denies effective in Prompt mode, where allow
    /// and ask escalation are otherwise deferred to the interactive prompter.
    /// Returns the same audit-formatted reason a full [`Self::authorize`] deny
    /// would produce.
    #[must_use]
    pub fn deny_reason(&self, tool_name: &str, input: &str) -> Option<String> {
        // A phase block is as unconditional as an operator deny, so the
        // enforcement layer must see it here too — otherwise Prompt mode would
        // defer the call to the interactive prompter and let it through.
        if let Some(reason) = self.phase_tool_block_reason(tool_name) {
            return Some(reason);
        }
        self.rule_signals(tool_name, input).deny.map(|reason| {
            permission_audit_reason(
                reason,
                ModeAudit {
                    current_mode: self.active_mode(),
                    required_mode: self.required_mode_for(tool_name),
                    phase_clamp_base: self.phase_clamp_base,
                    read_only_hold: None,
                },
            )
        })
    }

    /// Which files a `search` leaves out: each it would be refused to look in by itself,
    /// and each a person wants to be asked about. A person who was asked about the search
    /// has said yes to it, so only the former are left out then.
    pub fn left_out_of<'a>(&'a self, search: &'a str, input: &str) -> impl Fn(&Path) -> bool + 'a {
        let asked = self.rule_signals(search, input).ask.is_some();
        move |file| {
            let alone = serde_json::json!({ "path": file.to_string_lossy() }).to_string();
            let said = self.rule_signals(search, &alone);
            said.deny.is_some() || (!asked && said.ask.is_some())
        }
    }

    /// Whether the rules refuse every call to `tool_name`, whatever its input
    /// and whatever the mode — a tool the person denied outright, which the
    /// model is then not offered (the deferred-tool line, `ToolSearch`, a "did
    /// you mean"). Read from the very rules `rule_signals` judges a
    /// call by, and a rule's deny comes before the mode and the hooks there,
    /// so a tool this answers for is refused in every mode.
    ///
    /// - The lists: a `deny` rule naming the tool with no subject (`WebSearch`,
    ///   not `WebSearch(…)`) — a deny that matches is never outweighed.
    /// - The ordered rules (which, when there are any, are all that is read):
    ///   read from the last, a subject-less deny comes before any `allow` or
    ///   `ask` of the tool, which lets some input through.
    ///
    /// A tool is refused with the one whose refusals hold for it as well
    /// (`held_by`): `Write` with `Edit`, `Grep` with `Read`, `SpawnMultiAgent`
    /// with `Agent`. A patch is judged by the files it changes, so every one is
    /// refused when a patch that only edits and one that only adds would be.
    ///
    /// A phase block is not counted: it lifts when the phase ends. Nor is the
    /// mode: a session's mode changes under it.
    #[must_use]
    pub fn denies_every_call(&self, tool_name: &str) -> bool {
        let tool = tool_key(tool_name);
        let (edit, write) = (CoreTool::Edit.handler(), CoreTool::Write.handler());
        let refused = |names: &[&str]| {
            let above = self.rules_above.iter().map(|(_, rules)| rules);
            std::iter::once(&self.rules).chain(above).any(|rules| rules.denies_outright(names))
        };
        if tool == APPLY_PATCH {
            return refused(&[APPLY_PATCH, edit]) && refused(&[APPLY_PATCH, write, edit]);
        }
        match held_by(&tool) {
            Some(holder) => refused(&[&tool, holder]),
            None => refused(&[&tool]),
        }
    }

    #[must_use]
    pub fn authorize(
        &self,
        tool_name: &str,
        input: &str,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        self.authorize_with_context(tool_name, input, &PermissionContext::default(), prompter)
    }

    /// [`Self::authorize`] for a bash command the kill guard let through
    /// where nobody can be asked
    /// ([`crate::kill_guard::judge_where_nobody_can_ask`]): the mode and the
    /// rules decide the rest, and the processes are not read a second time
    /// (t-81315).
    #[must_use]
    pub fn authorize_let_through(
        &self,
        call: &crate::kill_guard::LetThrough,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        let input = serde_json::json!({ "command": call.command() }).to_string();
        self.authorize_by_mode_and_rules("bash", &input, &PermissionContext::default(), prompter)
    }

    /// The decision for one call. A call through the wrapper is judged as the
    /// call it carries — `CapabilityInvoke` is an address and grants nothing —
    /// and a schedule zo asks for, or one it deletes, is a person's to
    /// approve in every mode ([`crate::schedule_guard`]) — one that would
    /// register nothing is refused with why, and nobody is asked.
    ///
    /// A bash command that would send a signal is
    /// judged by the kill guard first (t-80732): a signal to the window is
    /// refused whatever the mode, the rules or a hook say, and nobody is
    /// asked; one that needs a person's yes is put to the person, once and
    /// for this call alone — no rule an earlier yes left behind answers it —
    /// and refused when there is nobody to ask. The question also stands for
    /// any escalation the mode would have asked about, so a person is asked
    /// once; a call the mode or the rules refuse outright is refused unasked,
    /// and so is every such question in a pane the ledger summoned as a
    /// worker, which nobody watches. Where the mode or the rules would run the
    /// call without asking — full access, an allow rule — the question is
    /// refused unasked too, with what to do instead, as the window's hook
    /// answers it (t-82420): nobody is expected at a question there, and one
    /// left unanswered stalls the turn. Right after the kill guard, the desk
    /// guard refuses a command that moves the person's screen, in every mode
    /// and unasked ([`crate::desk_guard`], t-104888), and the schedule guard
    /// one that registers or deletes a schedule from the shell, past the
    /// question ([`crate::schedule_guard::refused_in_a_shell`]).
    #[must_use]
    pub fn authorize_with_context(
        &self,
        tool_name: &str,
        input: &str,
        context: &PermissionContext,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        let shell = shell_command(tool_name, input);
        let verdict = shell
            .as_ref()
            .and_then(|(shell, command)| crate::kill_guard::judged(*shell, command));
        if !matches!(verdict, Some(KillVerdict::Deny { .. })) {
            if let Some(reason) = shell.as_ref().and_then(|(shell, command)| {
                crate::desk_guard::refused(*shell, command)
                    .or_else(|| crate::schedule_guard::refused_in_a_shell(command))
            }) {
                return PermissionOutcome::Deny { reason };
            }
        }
        match verdict {
            Some(KillVerdict::Deny { reason }) => PermissionOutcome::Deny {
                reason: crate::kill_guard::refusal(&reason),
            },
            // A pane the ledger summoned as a worker: nobody watches it, so
            // nobody is asked.
            Some(KillVerdict::Ask { reason }) if crate::kill_guard::in_a_summoned_worker_pane() => {
                PermissionOutcome::Deny {
                    reason: crate::kill_guard::unanswered(&reason),
                }
            }
            Some(KillVerdict::Ask { reason }) => match self.alone(tool_name, input, &Self::without_hook_allow(context)) {
                Alone::Refuses(reason) => PermissionOutcome::Deny { reason },
                Alone::Runs => PermissionOutcome::Deny {
                    reason: crate::kill_guard::unasked(&reason),
                },
                Alone::Asks => self.ask_a_person(
                    tool_name,
                    input,
                    reason.clone(),
                    crate::kill_guard::unanswered(&reason),
                    prompter,
                ),
            },
            Some(KillVerdict::Allow) | None => {
                // The wrapper is an address and grants nothing: the call it
                // carries is the one judged, by every line of this function,
                // as if the model had named it.
                if let Some((carried, arguments)) = carried_call(tool_name, input) {
                    return self.authorize_with_context(&carried, &arguments, context, prompter);
                }
                match crate::schedule_guard::asked(tool_name, input, self.schedule_workspace.as_deref()) {
                    Some(asked) => self.authorize_asked_schedule(tool_name, input, context, asked, prompter),
                    None => match crate::schedule_guard::registers_nothing(tool_name, input) {
                        // A yes to it would register nothing, so nobody is
                        // asked in any mode: the model is told why, in the
                        // words the tool would refuse the call with.
                        Some(reason) => PermissionOutcome::Deny { reason },
                        None => self.authorize_by_mode_and_rules(tool_name, input, context, prompter),
                    },
                }
            }
        }
    }

    /// A schedule zo asks for, or one it deletes, is a person's to approve,
    /// whatever the mode and the rules would do with the call
    /// ([`crate::schedule_guard`]). What they refuse without asking — a deny
    /// rule, a mode that never asks — stays refused. Everything else, a call
    /// they would run unasked included, is put to a person as `asked`'s
    /// card, with no lasting allow; and where nobody can be asked — no
    /// prompter, or a pane the ledger summoned as a worker, which nobody
    /// watches — it is refused with where to ask instead, in the words of
    /// what `asked` says the call does.
    fn authorize_asked_schedule(
        &self,
        tool_name: &str,
        input: &str,
        context: &PermissionContext,
        asked: (String, crate::schedule_guard::Act),
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        let (card, act) = asked;
        if let Alone::Refuses(reason) = self.alone(tool_name, input, &Self::without_hook_allow(context)) {
            return PermissionOutcome::Deny { reason };
        }
        if prompter.is_none() || crate::kill_guard::in_a_summoned_worker_pane() {
            return PermissionOutcome::Deny {
                reason: act.nobody_to_ask(),
            };
        }
        self.ask_a_person(tool_name, input, card, act.unanswered(), prompter)
    }

    /// What the mode, the rules and the hooks would do with a call by
    /// themselves.
    fn alone(&self, tool_name: &str, input: &str, context: &PermissionContext) -> Alone {
        let mut would_ask = WouldAsk::default();
        match self.authorize_by_mode_and_rules(tool_name, input, context, Some(&mut would_ask)) {
            PermissionOutcome::Deny { reason } if !would_ask.asked => Alone::Refuses(reason),
            PermissionOutcome::Allow => Alone::Runs,
            PermissionOutcome::Deny { .. } => Alone::Asks,
        }
    }

    fn without_hook_allow(context: &PermissionContext) -> PermissionContext {
        match context.override_decision() {
            Some(PermissionOverride::Allow) => PermissionContext::default(),
            _ => context.clone(),
        }
    }

    /// Puts a call to a person and to nobody else: the question says `says`
    /// and offers no lasting allow, and a no — or nobody to ask — reads
    /// `unanswered`.
    fn ask_a_person(
        &self,
        tool_name: &str,
        input: &str,
        says: String,
        unanswered: String,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        Self::prompt_or_deny(
            tool_name,
            input,
            ModeAudit {
                current_mode: self.active_mode(),
                required_mode: self.required_mode_for_input(tool_name, input),
                phase_clamp_base: self.phase_clamp_base,
                read_only_hold: None,
            },
            Some(says),
            Some(unanswered),
            true,
            prompter,
        )
    }

    /// [`Self::authorize_with_context`] as the mode, the rules and the hooks
    /// decide it.
    fn authorize_by_mode_and_rules(
        &self,
        tool_name: &str,
        input: &str,
        context: &PermissionContext,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        // Before rules, modes, and hook overrides: a phase block is structural.
        // A `PreToolUse` hook returning Allow must not resurrect a delegation
        // call inside a PLAN/VERIFY leg, which is exactly what checking this
        // after the override arm would do.
        if let Some(reason) = self.phase_tool_block_reason(tool_name) {
            return PermissionOutcome::Deny { reason };
        }
        let signals = self.rule_signals(tool_name, input);
        let current_mode = self.mode_for(tool_name);
        let required_mode = self.required_mode_for_input(tool_name, input);
        let mode_audit = ModeAudit {
            current_mode,
            required_mode,
            phase_clamp_base: self.phase_clamp_base,
            // A tool the hold lets through is judged under the session's own
            // mode, so a refusal of it is the session's, not the hold's.
            read_only_hold: self
                .read_only_hold
                .filter(|held| !held.hold.lets_through(tool_name)),
        };

        if let Some(reason) = signals.deny {
            return PermissionOutcome::Deny {
                reason: permission_audit_reason(reason, mode_audit),
            };
        }

        let ask_reason = signals.ask;
        let allow_matched = signals.allow;

        match context.override_decision() {
            Some(PermissionOverride::Deny) => {
                return PermissionOutcome::Deny {
                    reason: context.override_reason().map_or_else(
                        || format!("tool '{shown}' denied by hook", shown = wire_tool_name(tool_name)),
                        ToOwned::to_owned,
                    ),
                };
            }
            Some(PermissionOverride::Ask) => {
                let reason = context.override_reason().map_or_else(
                    || format!("tool '{shown}' requires approval due to hook guidance", shown = wire_tool_name(tool_name)),
                    ToOwned::to_owned,
                );
                return Self::prompt_or_deny(
                    tool_name,
                    input,
                    mode_audit,
                    Some(reason),
                    None,
                    false,
                    prompter,
                );
            }
            Some(PermissionOverride::Allow) => {
                if let Some(reason) = ask_reason {
                    return Self::prompt_or_deny(
                        tool_name,
                        input,
                        mode_audit,
                        Some(reason),
                        None,
                        false,
                        prompter,
                    );
                }
                if allow_matched
                    || current_mode == PermissionMode::Allow
                    || current_mode.satisfies(required_mode)
                    || (mode_audit.phase_clamp_base.is_none()
                        && mode_audit.read_only_hold.is_none()
                        && matches!(
                            current_mode,
                            PermissionMode::Prompt | PermissionMode::WorkspaceWrite
                        ))
                {
                    return PermissionOutcome::Allow;
                }
            }
            None => {}
        }

        Self::evaluate_standard_decision(
            tool_name,
            input,
            mode_audit,
            ask_reason,
            allow_matched,
            prompter,
        )
    }

    /// Standard permission decision once hook overrides are resolved: honor an
    /// `ask` signal, allow when the mode/rule permits, prompt on a legal
    /// escalation, otherwise deny. Split out of [`Self::authorize_with_context`].
    fn evaluate_standard_decision(
        tool_name: &str,
        input: &str,
        mode_audit: ModeAudit,
        ask_reason: Option<String>,
        allow_matched: bool,
        prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        let ModeAudit {
            current_mode,
            required_mode,
            ..
        } = mode_audit;
        if let Some(reason) = ask_reason {
            return Self::prompt_or_deny(tool_name, input, mode_audit, Some(reason), None, false, prompter);
        }

        if allow_matched
            || current_mode == PermissionMode::Allow
            || current_mode.satisfies(required_mode)
        {
            return PermissionOutcome::Allow;
        }

        if current_mode == PermissionMode::Prompt
            || (current_mode == PermissionMode::WorkspaceWrite
                && required_mode == PermissionMode::DangerFullAccess)
        {
            // Two wordings, one decision point. The prompt asks; the denial
            // explains. Sharing one string here used to put "This denial is
            // mode-based and deterministic — do not retry it" inside a dialog
            // that was still asking the user to approve.
            let prompt_reason = Some(format!(
                "tool '{shown}' requests escalation from {} to {} — approve to run it, or deny",
                current_mode.as_str(),
                required_mode.as_str(),
                shown = wire_tool_name(tool_name),
            ));
            let deny_reason = Some(permission_audit_reason(
                format!(
                    "tool '{shown}' requires approval to escalate from {} to {}",
                    current_mode.as_str(),
                    required_mode.as_str(),
                    shown = wire_tool_name(tool_name),
                ),
                mode_audit,
            ));
            return Self::prompt_or_deny(
                tool_name,
                input,
                mode_audit,
                prompt_reason,
                deny_reason,
                false,
                prompter,
            );
        }

        PermissionOutcome::Deny {
            reason: permission_audit_reason(
                format!(
                    "tool '{shown}' requires {} permission; current mode is {}",
                    required_mode.as_str(),
                    current_mode.as_str(),
                    shown = wire_tool_name(tool_name),
                ),
                mode_audit,
            ),
        }
    }

    /// `deny_reason` is the wording used when the request ends in a denial;
    /// `None` reuses `reason` (ask rules and hook `Ask` overrides, whose single
    /// wording reads correctly both as a question and as a refusal).
    fn prompt_or_deny(
        tool_name: &str,
        input: &str,
        mode_audit: ModeAudit,
        reason: Option<String>,
        deny_reason: Option<String>,
        person_only: bool,
        mut prompter: Option<&mut dyn PermissionPrompter>,
    ) -> PermissionOutcome {
        let request = PermissionRequest {
            tool_name: tool_name.to_string(),
            input: input.to_string(),
            current_mode: mode_audit.current_mode,
            required_mode: mode_audit.required_mode,
            reason: reason.clone(),
            deny_reason: deny_reason.clone(),
            person_only,
        };

        match prompter.as_mut() {
            Some(prompter) => match prompter.decide(&request) {
                PermissionPromptDecision::Allow => PermissionOutcome::Allow,
                PermissionPromptDecision::Deny { reason } => PermissionOutcome::Deny { reason },
            },
            // No prompter = nobody can approve, so this resolves as a denial and
            // takes the denial wording. `permission_audit_reason` is idempotent
            // (it early-returns once the audit sentence is present), so an
            // already-suffixed `deny_reason` passes through byte-identical.
            None => PermissionOutcome::Deny {
                reason: permission_audit_reason(
                    deny_reason.or(reason).unwrap_or_else(|| {
                        format!(
                            "tool '{shown}' requires approval to run while mode is {}",
                            mode_audit.current_mode.as_str(),
                            shown = wire_tool_name(tool_name),
                        )
                    }),
                    mode_audit,
                ),
            },
        }
    }

    /// Resolve what the configured rules say about a `(tool, input)` pair,
    /// independent of mode and hook overrides: the strictest they say of
    /// anything the call does ([`acts`]). One act refused refuses the call, one
    /// asked about is a question about it, and it runs unasked by a rule only
    /// when every act may, or only reads beside one that may. The rules above an
    /// agent are heard beside its own, for all but what they allow.
    fn rule_signals(&self, tool_name: &str, input: &str) -> RuleSignals {
        if self.rules.is_empty() && self.rules_above.is_empty() {
            return RuleSignals::default();
        }
        let calls = self.folder();
        let said = |rules: &RuleSet, folder: &Path| {
            let mut every = RuleSignals { allow: true, ..RuleSignals::default() };
            let mut one_allowed = false;
            for act in acts(tool_name, input, Folders { calls: &calls, rules: folder }, rules) {
                let mut said = rules.on(&act);
                one_allowed |= said.allow;
                said.allow |= act.reads;
                every = every.and(said);
            }
            every.allow &= one_allowed;
            every
        };
        self.rules_above
            .iter()
            .map(|(folder, rules)| RuleSignals { allow: true, ..said(rules, folder) })
            .fold(said(&self.rules, &calls), RuleSignals::and)
    }
}

/// A set of rules, judged by itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RuleSet {
    allow: Vec<PermissionRule>,
    deny: Vec<PermissionRule>,
    ask: Vec<PermissionRule>,
    /// OpenCode-compatible ordered rules. When non-empty, the last rule that
    /// matches a request wins and supersedes the category vectors above.
    ordered: Vec<PermissionDecisionRule>,
}

impl RuleSet {
    /// The rules of `config`, the paths they name read from `folder`.
    fn read(config: &RuntimePermissionRuleConfig, folder: &Path) -> Self {
        let read = |rules: &[String]| -> Vec<PermissionRule> {
            rules.iter().map(|rule| PermissionRule::parse(rule).read_from(folder)).collect()
        };
        // Ordered specs are validated at config load (see config parsers), so a
        // parse failure here should not happen; skip rather than panic if it does.
        let ordered = config
            .rules()
            .iter()
            .filter_map(|spec| parse_decision_rule(spec).ok())
            .map(|PermissionDecisionRule { rule, action }| PermissionDecisionRule { rule: rule.read_from(folder), action })
            .collect();
        Self { allow: read(config.allow()), deny: read(config.deny()), ask: read(config.ask()), ordered }
    }

    fn is_empty(&self) -> bool {
        self.ordered.is_empty() && [&self.allow, &self.deny, &self.ask].iter().all(|rules| rules.is_empty())
    }

    /// Whether one of the rules is as `is` says.
    fn any(&self, is: impl Fn(&PermissionRule) -> bool) -> bool {
        let ordered = self.ordered.iter().map(|ordered| &ordered.rule);
        [&self.allow, &self.deny, &self.ask].into_iter().flatten().chain(ordered).any(is)
    }

    /// What the rules say of one act, under any name it goes by.
    ///
    /// When OpenCode-compatible ordered rules are configured they are the sole
    /// authority and the *last* rule that meets a name decides for it. An allow
    /// or an ask decides for the names that hold for the one it meets too, never
    /// for a nearer one: under `Write=deny` and a later `Edit=allow`, a `Write`
    /// is refused. Otherwise the legacy category vectors apply (first match
    /// within each, deny > ask > allow).
    fn on(&self, act: &Act<'_>) -> RuleSignals {
        let deny = |rule: &PermissionRule| deny_rule_reason(&act.shown, &rule.raw);
        let ask = |rule: &PermissionRule| ask_rule_reason(&act.shown, &rule.raw);
        if !self.ordered.is_empty() {
            let mut names = act.names.as_slice();
            let mut said = RuleSignals::default();
            for PermissionDecisionRule { rule, action } in self.ordered.iter().rev() {
                let Some(nearest) = names.iter().position(|name| rule.matches(name, *action)) else {
                    continue;
                };
                match action {
                    PermissionRuleAction::Deny => {
                        return RuleSignals { deny: Some(deny(rule)), ..RuleSignals::default() };
                    }
                    PermissionRuleAction::Ask => {
                        said.ask.get_or_insert_with(|| ask(rule));
                    }
                    PermissionRuleAction::Allow => said.allow |= names[nearest].grants,
                }
                names = &names[..nearest];
            }
            said.allow &= said.ask.is_none();
            return said;
        }

        let meets = |rule: &PermissionRule, action| act.names.iter().any(|name| rule.matches(name, action));
        RuleSignals {
            deny: self.deny.iter().find(|rule| meets(rule, PermissionRuleAction::Deny)).map(deny),
            ask: self.ask.iter().find(|rule| meets(rule, PermissionRuleAction::Ask)).map(ask),
            allow: self.allow.iter().any(|rule| {
                act.names.iter().any(|name| name.grants && rule.matches(name, PermissionRuleAction::Allow))
            }),
        }
    }

    /// Whether the rules refuse everything that goes by all of `names`, the
    /// nearest first: what [`Self::on`] says of an act, whatever it is about.
    fn denies_outright(&self, names: &[&str]) -> bool {
        let whole = |rule: &PermissionRule| matches!(rule.matcher, PermissionRuleMatcher::Any);
        let mut names = names;
        for PermissionDecisionRule { rule, action } in self.ordered.iter().rev() {
            let Some(nearest) = names.iter().position(|name| *name == rule.tool_name) else {
                continue;
            };
            match action {
                PermissionRuleAction::Deny if whole(rule) => return true,
                PermissionRuleAction::Deny => {}
                PermissionRuleAction::Allow | PermissionRuleAction::Ask => names = &names[..nearest],
            }
        }
        self.ordered.is_empty()
            && self.deny.iter().any(|rule| whole(rule) && names.contains(&rule.tool_name.as_str()))
    }
}

/// `folder` as the disk has it, by which the paths in it are known.
fn as_on_disk(folder: &Path) -> PathBuf {
    folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf())
}

/// Where paths start.
#[derive(Clone, Copy)]
struct Folders<'a> {
    /// Those of a call: the folder its tool reads a path from.
    calls: &'a Path,
    /// Those of the rules it is held against.
    rules: &'a Path,
}

/// One thing a call does, as the rules know it.
struct Act<'a> {
    /// What a refusal and a question call it.
    shown: String,
    /// Every name a rule may know it by, from the nearest, what the call is
    /// called, to the most general.
    names: Vec<ActName<'a>>,
    /// Whether it is proven to only read: beside an act a rule allows it runs
    /// unasked as well.
    reads: bool,
}

/// One name of an [`Act`]: a tool, and what the act is about under it.
struct ActName<'a> {
    /// The tool's key. A rule holds its tool name the same way, so `Bash(rm:*)`
    /// meets a call to `bash` (t-81312) and `Edit(src/**)` one to `edit_file`
    /// (t-96186).
    tool: String,
    about: About<'a>,
    /// Whether an allow of this name lets the act run, or only what is refused
    /// or asked about under it holds.
    grants: bool,
    /// Whether what is refused or asked about under it holds only by the path of
    /// the file, and says nothing about the act when the rule names the tool alone.
    by_path: bool,
    /// The program of a shell line it is, which a rule that names a command is
    /// compared with in place of `about`.
    ran: Option<Rc<shell::Ran>>,
}

/// The texts a rule's subject is matched against.
#[derive(Clone, Default)]
struct About<'a> {
    /// What the act is about: what an allow has to name.
    named: Vec<Cow<'a, str>>,
    /// What else the call says, or comes to: a refusal or a question may name it
    /// too.
    also: Vec<Cow<'a, str>>,
}

/// What a call does, act by act, read as its tool reads it, so that what is
/// judged is what runs. Each file a patch changes is an act of its own, and so
/// is each helper a `SpawnMultiAgent` starts and, where one of the `rules` names
/// a command or a file, each program a shell line runs. Every other call is one
/// act.
fn acts<'a>(tool_name: &str, input: &'a str, folders: Folders<'_>, rules: &RuleSet) -> Vec<Act<'a>> {
    let tool = tool_key(tool_name);
    let arguments = arguments_as_read(tool_name, input).unwrap_or_default();
    let of_files = || rules.any(|rule| matches!(rule.matcher, PermissionRuleMatcher::Files(_)));
    let several = match tool.as_str() {
        APPLY_PATCH => files_patched(tool_name, &arguments, input, folders),
        SPAWN_MULTI_AGENT => helpers_started(tool_name, &arguments, input),
        shell if shell::is_shell(shell) => {
            let files = of_files().then_some(folders);
            let read = files.is_some() || rules.any(|rule| rule.tool_name == shell && rule.shell.is_some());
            if read { shell::programs_run(tool_name, &arguments, files) } else { Vec::new() }
        }
        _ => Vec::new(),
    };
    if !several.is_empty() {
        return several;
    }
    let about = file_named(&tool, &arguments)
        .map_or_else(|| subjects(&tool, &arguments, input), |path| files::touched(Path::new(path), folders));
    let searches = [CoreTool::Grep.handler(), CoreTool::Glob.handler()].contains(&tool.as_str());
    let held = if searches { places_searched(&tool, &arguments, folders) } else { about.clone() };
    vec![Act { shown: tool_name.to_string(), names: names_of(&tool, about, &held), reads: false }]
}

/// The names of an act of `tool`: its own, which is `about` this, and those of
/// the tools whose refusals hold for it, under which it is about `held`. A file
/// the person refuses to have read is not changed either: a change says what the
/// file holds, and may put anything in its place.
fn names_of<'a>(tool: &str, about: About<'a>, held: &About<'a>) -> Vec<ActName<'a>> {
    let (edit, read) = (CoreTool::Edit.handler(), CoreTool::Read.handler());
    let holder = held_by(tool);
    let changes = tool == edit || holder == Some(edit);
    let known_as = |tool: &str, by_path| ActName { tool: tool.to_string(), about: held.clone(), grants: false, by_path, ran: None };
    let holders = holder.map(|holder| known_as(holder, false)).into_iter().chain(changes.then(|| known_as(read, true)));
    std::iter::once(ActName { tool: tool.to_string(), about, grants: true, by_path: false, ran: None }).chain(holders).collect()
}

/// The tool, by its key, whose refusals hold for `tool` as well. What the
/// person refuses or wants to be asked about for `Edit` holds for every tool
/// that changes a file, for `Read` for every tool that shows what a file or a
/// folder holds, and for `Agent` for a helper `SpawnMultiAgent` starts. An
/// allow stays with the tool it names.
fn held_by(tool: &str) -> Option<&'static str> {
    match tool {
        "write_file" | "multiedit" | "notebookedit" => Some(CoreTool::Edit.handler()),
        "read_image" | "grep_search" | "glob_search" => Some(CoreTool::Read.handler()),
        SPAWN_MULTI_AGENT => Some("agent"),
        _ => None,
    }
}

/// Every way to say the file or the folder at `path`, for a refusal or a
/// question: each with a slash at its end as well, the way a rule about all that
/// a folder holds has it, `Read(secrets/**)`.
fn place(path: &Path, folders: Folders<'_>) -> impl Iterator<Item = Cow<'static, str>> {
    let About { named, also } = files::touched(path, folders);
    named.into_iter().chain(also).flat_map(|place| [Cow::Owned(format!("{}/", place.trim_end_matches('/'))), place])
}

/// What a search reads: the folder or the file it looks in, and in it the folder
/// its file pattern starts from, never what it looks for.
fn places_searched(tool: &str, arguments: &Value, folders: Folders<'_>) -> About<'static> {
    let text = |field: &str| arguments.get(field).and_then(Value::as_str).map(str::trim);
    let base = Path::new(text("path").unwrap_or_default());
    let pattern = if tool == CoreTool::Glob.handler() { "pattern" } else { "glob" };
    let below = text(pattern).filter(|pattern| !pattern.starts_with('!')).map(glob_roots);
    let named = std::iter::once(PathBuf::new())
        .chain(below.unwrap_or_default())
        .flat_map(|root| place(&base.join(root), folders))
        .collect();
    About { named, ..About::default() }
}

/// The files a call of the patch tool changes. Each is known as the patch and
/// as the `Edit` or `Write` its change amounts to: a file the patch puts there,
/// deletes or moves onto is written. A patch the tool cannot read changes
/// nothing and has none.
fn files_patched<'a>(tool_name: &str, arguments: &Value, input: &'a str, folders: Folders<'_>) -> Vec<Act<'a>> {
    let patch = arguments.get("input").and_then(Value::as_str).unwrap_or_default();
    let operations = parse_patch(patch).unwrap_or_default();
    operations
        .iter()
        .flat_map(PatchOperation::changes)
        .map(|(amounts_to, path)| {
            let whole = About { named: vec![Cow::Borrowed(input.trim())], ..About::default() };
            let patch = ActName { tool: APPLY_PATCH.to_string(), about: whole, grants: true, by_path: false, ran: None };
            let file = files::touched(Path::new(path), folders);
            let change = names_of(amounts_to.handler(), file.clone(), &file);
            Act { shown: format!("{tool_name} on {path}"), names: std::iter::once(patch).chain(change).collect(), reads: false }
        })
        .collect()
}

/// The helpers a `SpawnMultiAgent` call starts, each known by its type, as
/// `Agent` knows the one it starts, and by the call as a whole. The list is
/// read as the tool reads it: a lone helper, or JSON in a string, is the list.
fn helpers_started<'a>(tool_name: &str, arguments: &Value, input: &'a str) -> Vec<Act<'a>> {
    let sent = arguments.get("agents");
    let in_a_string = sent.and_then(Value::as_str).and_then(|text| parse_sent_json(text).ok());
    let helpers = match in_a_string.as_ref().or(sent) {
        Some(Value::Array(helpers)) => helpers.as_slice(),
        Some(helper @ Value::Object(_)) => std::slice::from_ref(helper),
        _ => &[],
    };
    helpers
        .iter()
        .map(|helper| {
            let kind = helper.get("subagent_type").and_then(Value::as_str).map(str::trim).filter(|kind| !kind.is_empty());
            let typed = kind.map(|kind| Cow::Owned(kind.to_string()));
            let about = About {
                named: std::iter::once(Cow::Borrowed(input.trim())).chain(typed).collect(),
                also: kind.is_none().then(untyped_helper).into_iter().collect(),
            };
            Act {
                shown: kind.map_or_else(|| tool_name.to_string(), |kind| format!("{tool_name} for {kind}")),
                names: names_of(SPAWN_MULTI_AGENT, about.clone(), &about),
                reads: false,
            }
        })
        .collect()
}

/// The type a helper is given when its call names none.
fn untyped_helper() -> Cow<'static, str> {
    Cow::Borrowed(BuiltinSubagentProfile::GeneralPurpose.key())
}

/// What the mode, the rules and the hooks would do with a call by themselves
/// ([`PermissionPolicy::alone`]): what a guard that asks a person of its own
/// accord — the kill guard, the schedule guard — reads before it asks.
enum Alone {
    /// Refuse it without asking anyone, for this reason.
    Refuses(String),
    /// Run it without asking anyone.
    Runs,
    /// Put it to a person.
    Asks,
}

/// Says no, and remembers whether it was asked: whether the mode, the rules
/// and the hooks alone would put a call to a person.
#[derive(Default)]
struct WouldAsk {
    asked: bool,
}

impl PermissionPrompter for WouldAsk {
    fn decide(&mut self, _request: &PermissionRequest) -> PermissionPromptDecision {
        self.asked = true;
        PermissionPromptDecision::Deny {
            reason: String::new(),
        }
    }
}

/// The mode facts a denial's audit trailer is built from: the live (possibly
/// phase-clamped) mode, the mode the call needs, the stronger session mode
/// saved by an active PLAN/VERIFY clamp (`None` outside one), and the hold an
/// unattended turn runs under (`None` outside one).
#[derive(Clone, Copy)]
struct ModeAudit {
    current_mode: PermissionMode,
    required_mode: PermissionMode,
    phase_clamp_base: Option<PermissionMode>,
    read_only_hold: Option<HeldMode>,
}

fn permission_audit_reason(reason: String, mode_audit: ModeAudit) -> String {
    let ModeAudit {
        current_mode,
        required_mode,
        phase_clamp_base,
        read_only_hold,
    } = mode_audit;
    if reason.contains("Permission audit:") {
        return reason;
    }

    let mut audit = format!(
        "Permission audit: active mode is {}; required mode is {}.",
        current_mode.as_str(),
        required_mode.as_str()
    );
    if reason.contains("denied by rule") {
        audit.push_str(" To allow explicitly, remove or change the matching permission deny rule.");
    } else if reason.contains("ask rule") {
        // Said only where nobody can be asked: a prompter shows the question itself.
        audit.push_str(" The rule asks for a person, and nobody can be asked here. A helper leaves the call to the main conversation and says so, which makes it by itself, not from inside another tool.");
    } else if let Some(base) = phase_clamp_base {
        // The restriction is the PLAN/VERIFY phase, which runs read-only
        // whatever the session's mode: steer the model back to finishing the
        // phase, never off to request a permission (t-132606) — no mode
        // change lifts the phase, and in a workspace-write session the advice
        // named `/permissions danger-full-access` for a read the phase refuses.
        audit.push(' ');
        audit.push_str(PhaseRefusal::ReadOnly.cause());
        if base.satisfies(required_mode) {
            audit.push_str(
                " — NOT from the session permission mode, which already allows this call. \
                 Mutating tools come back automatically in the implementation phase.",
            );
        } else {
            audit.push_str(
                " whatever the session permission mode is: no permission change lifts it \
                 while the phase runs.",
            );
        }
        audit.push_str(
            " Finish this phase's plan/analysis output; do not retry this call in this phase \
             and do not ask the user to change permissions.",
        );
    } else if let Some(held) =
        read_only_hold.filter(|_| !current_mode.satisfies(required_mode))
    {
        // The hold of an unattended run, not the user's mode (t-117004):
        // `/permissions` would not lift it, so the model is told the hold and
        // the way past it instead of being sent to ask for a mode change.
        audit.push_str(&held.hold.for_the_model(held.base));
    } else {
        let _ = write!(
            audit,
            " This denial is mode-based and deterministic — the identical call will be denied \
             again, so do not retry it. Continue with tools allowed under {} mode, or ask the \
             user to escalate (TUI: `/permissions {}`, or restart with `--permission-mode {}`).",
            current_mode.as_str(),
            required_mode.as_str(),
            required_mode.as_str()
        );
    }

    format!("{reason}. {audit}")
}

/// The user-facing reason shown when a deny rule (`raw`) blocks `tool_name`.
/// Shared by the ordered and legacy branches of [`PermissionPolicy::rule_signals`]
/// so the wording lives in one place.
fn deny_rule_reason(tool_name: &str, raw: &str) -> String {
    let tool_name = wire_tool_name(tool_name);
    format!("Permission to use {tool_name} has been denied by rule '{raw}'")
}

/// The user-facing reason shown when an ask rule (`raw`) forces a prompt for
/// `tool_name`.
fn ask_rule_reason(tool_name: &str, raw: &str) -> String {
    format!("tool '{shown}' requires approval due to ask rule '{raw}'", shown = wire_tool_name(tool_name))
}

/// What the configured permission rules say about a request, before mode and
/// hook-override handling. `deny`/`ask` carry the human-facing reason string.
#[derive(Debug, Default)]
struct RuleSignals {
    deny: Option<String>,
    ask: Option<String>,
    allow: bool,
}

impl RuleSignals {
    /// The strictest of both.
    fn and(self, other: Self) -> Self {
        Self { deny: self.deny.or(other.deny), ask: self.ask.or(other.ask), allow: self.allow && other.allow }
    }
}

/// The effect of a single OpenCode-compatible permission rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionRuleAction {
    Allow,
    Ask,
    Deny,
}

impl PermissionRuleAction {
    fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "allow" => Some(Self::Allow),
            "ask" => Some(Self::Ask),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// A matcher paired with the action it triggers, used for OpenCode-style ordered
/// permission evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PermissionDecisionRule {
    rule: PermissionRule,
    action: PermissionRuleAction,
}

/// Why an ordered permission rule spec (`"bash(git *)=allow"`) is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PermissionRuleSpecError {
    /// The spec has no `=action` suffix.
    MissingAction { spec: String },
    /// The action after `=` is not one of allow/ask/deny.
    UnknownAction { spec: String, action: String },
}

impl std::fmt::Display for PermissionRuleSpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingAction { spec } => write!(
                f,
                "rule '{spec}' is missing an '=action' suffix (e.g. 'bash(git *)=allow')"
            ),
            Self::UnknownAction { spec, action } => write!(
                f,
                "rule '{spec}' has unknown action '{action}'; use allow, ask, or deny"
            ),
        }
    }
}

/// Parse an OpenCode-compatible ordered rule spec such as `"bash(git *)=allow"`.
///
/// The action is taken from the text after the final `=`, so subjects may
/// themselves contain `=` (e.g. `bash(FOO=bar)=allow`).
fn parse_decision_rule(spec: &str) -> Result<PermissionDecisionRule, PermissionRuleSpecError> {
    let trimmed = spec.trim();
    let (rule_part, action_part) =
        split_decision_rule(trimmed).ok_or_else(|| PermissionRuleSpecError::MissingAction {
            spec: trimmed.to_string(),
        })?;
    let action = PermissionRuleAction::parse(action_part).ok_or_else(|| {
        PermissionRuleSpecError::UnknownAction {
            spec: trimmed.to_string(),
            action: action_part.trim().to_string(),
        }
    })?;
    Ok(PermissionDecisionRule {
        rule: PermissionRule::parse(rule_part.trim()),
        action,
    })
}

/// An ordered rule spec's rule and action: the text either side of its final
/// `=`, so a subject may itself carry `=`.
fn split_decision_rule(spec: &str) -> Option<(&str, &str)> {
    spec.rsplit_once('=')
}

/// Validate an ordered rule spec without retaining the parsed result. Used by
/// the config parser so malformed entries fail at load time.
pub(crate) fn validate_decision_rule_spec(spec: &str) -> Result<(), PermissionRuleSpecError> {
    parse_decision_rule(spec).map(|_| ())
}

/// An opaque record of the allow rules a scoped phase added via
/// [`PermissionPolicy::add_temporary_allow_rules`], handed back to
/// [`PermissionPolicy::remove_temporary_allow_rules`]. Holds only the rules it
/// actually inserted, so restoring never disturbs pre-existing grants; opaque so
/// the internal `PermissionRule` representation stays private.
#[derive(Debug, Clone, Default)]
pub struct TemporaryAllowGrant(Vec<PermissionRule>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PermissionRule {
    raw: String,
    /// The tool the rule names, as its key (`core_types::tool_names::tool_key`).
    tool_name: String,
    matcher: PermissionRuleMatcher,
    /// What a rule that names a command of a shell says beside its text.
    shell: Option<shell::Named>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PermissionRuleMatcher {
    Any,
    Exact(String),
    Prefix(String),
    /// Glob pattern (`*`, `?`, `[..]`) matched against the whole subject.
    /// Enables OpenCode-style rules such as `edit_file(*.env)` or
    /// `bash(git *)` that a literal `Exact`/`Prefix` match would silently
    /// never fire on — turning a `deny` rule into a no-op. `glob::Pattern`
    /// derives `Eq`, so the enclosing `PermissionRule` keeps its derives.
    Glob(glob::Pattern),
    /// The hosts a `WebFetch(domain:…)` rule names ([`host_matcher`]).
    Host(glob::Pattern),
    /// The files the rule of a file tool names ([`PermissionRule::read_from`]).
    Files(files::Files),
}

impl PermissionRule {
    fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        let (named, content) = split_rule(trimmed);
        let tool_name = tool_key(named);
        let domain = content.and_then(|content| content.trim().strip_prefix(DOMAIN));
        let matcher = match (domain, content) {
            (Some(domain), _) if tool_name == WEB_FETCH => host_matcher(domain),
            (_, content) => content.map_or(PermissionRuleMatcher::Any, parse_rule_matcher),
        };
        let shell = shell::is_shell(&tool_name).then(|| shell::Named::by(&matcher)).flatten();
        Self { raw: trimmed.to_string(), tool_name, matcher, shell }
    }

    /// The rule with the path it names, when it is one of a file tool, read from
    /// `folder`.
    fn read_from(mut self, folder: &Path) -> Self {
        let files = file_field(&self.tool_name).and_then(|_| files::Files::named_by(&self.matcher, folder));
        if let Some(files) = files {
            self.matcher = PermissionRuleMatcher::Files(files);
        }
        self
    }

    /// Whether the rule, which stands for `action`, knows an act by `name`. An
    /// allow has to name what the act is about; a refusal or a question may name
    /// whatever else the call says.
    fn matches(&self, name: &ActName<'_>, action: PermissionRuleAction) -> bool {
        if let (Some(ran), Some(named), true) = (&name.ran, &self.shell, self.tool_name == name.tool) {
            return match action {
                PermissionRuleAction::Allow => named.let_through(&self.matcher, ran),
                PermissionRuleAction::Ask | PermissionRuleAction::Deny => named.hold_back(&self.matcher, ran),
            };
        }
        let About { named, also } = &name.about;
        let also: &[Cow<'_, str>] = if action == PermissionRuleAction::Allow { &[] } else { also };
        let any = |meets: &dyn Fn(&str) -> bool| named.iter().chain(also).any(|text| meets(text));
        self.tool_name == name.tool
            && match &self.matcher {
                PermissionRuleMatcher::Any => !name.by_path || action == PermissionRuleAction::Allow,
                PermissionRuleMatcher::Files(files) if action == PermissionRuleAction::Allow => any(&|text| files.let_through(text)),
                PermissionRuleMatcher::Files(files) => any(&|text| files.hold_back(text)),
                // `also` is the name the call gives. The whole input, the first of
                // `named`, is no name, whatever letters it holds.
                PermissionRuleMatcher::Exact(skill) if self.tool_name == "skill" && action != PermissionRuleAction::Allow => {
                    any(&|text| text == skill) || also.iter().any(|asked| loads_skill(asked, skill))
                }
                PermissionRuleMatcher::Exact(expected) => any(&|text| text == expected),
                PermissionRuleMatcher::Prefix(prefix) => any(&|text| text.starts_with(prefix.as_str())),
                PermissionRuleMatcher::Glob(pattern) => any(&|text| pattern.matches(text)),
                PermissionRuleMatcher::Host(pattern) => any(&|text| {
                    let one_label = glob::MatchOptions { require_literal_separator: true, ..glob::MatchOptions::new() };
                    text.strip_prefix(DOMAIN)
                        .is_some_and(|host| pattern.matches_with(&host.replace('.', "/"), one_label))
                }),
            }
    }
}

/// Whether the `Skill` tool, asked for `asked`, loads `skill`: it looks past
/// case and separators, and past a range at the end (`deploy#L1-L9`).
fn loads_skill(asked: &str, skill: &str) -> bool {
    let whole = SkillRange::split(asked).map_or(asked, |(whole, _)| whole);
    [asked, whole].into_iter().any(|text| normalise_skill_name(text) == normalise_skill_name(skill))
}

/// A rule's tool name as written and its parenthesised subject, when the rule
/// has one: `Bash(rm:*)` is `Bash` and `rm:*`, a bare `Bash` only `Bash`.
fn split_rule(trimmed: &str) -> (&str, Option<&str>) {
    let open = find_first_unescaped(trimmed, '(');
    let close = find_last_unescaped(trimmed, ')');
    if let (Some(open), Some(close)) = (open, close) {
        if close == trimmed.len() - 1 && open < close {
            let tool_name = trimmed[..open].trim();
            if !tool_name.is_empty() {
                return (tool_name, Some(&trimmed[open + 1..close]));
            }
        }
    }
    (trimmed, None)
}

/// Whether `tool_name` is zo's shell tool in a spelling dispatch runs as it:
/// `Bash`, `BASH` and codex's `exec_command` run `bash`, so the kill guard and
/// the read-only classifier judge them as `bash` (t-81312, t-96186).
fn is_shell_tool(tool_name: &str) -> bool {
    CoreTool::of(tool_name) == Some(CoreTool::Bash)
}

/// The command a call to a shell tool runs, and the shell, as the kill
/// guard reads them: the bash tool's, and the `PowerShell` tool's (t-84973);
/// `None` for any other tool. The streaming turn judges it off its task
/// before [`PermissionPolicy::authorize_with_context`] asks (t-84911).
pub(crate) fn shell_command(
    tool_name: &str,
    input: &str,
) -> Option<(crate::kill_guard::Shell, String)> {
    let shell = if is_shell_tool(tool_name) {
        crate::kill_guard::Shell::Bash
    } else if normalize_tool_name(tool_name) == POWERSHELL_TOOL {
        crate::kill_guard::Shell::PowerShell
    } else {
        return None;
    };
    extract_bash_command(input).map(|command| (shell, command))
}

/// The `PowerShell` tool's name, as [`normalize_tool_name`] writes it.
const POWERSHELL_TOOL: &str = "powershell";

/// The key of the tool that starts several helpers in one call.
const SPAWN_MULTI_AGENT: &str = "spawnmultiagent";

/// The key of the tool that fetches a page.
const WEB_FETCH: &str = "webfetch";

/// What a rule about the host of an address begins with, and the text such a
/// rule is matched against: `domain:example.com`.
const DOMAIN: &str = "domain:";

/// The call a call through the wrapper carries
/// ([`core_types::tool_names::CAPABILITY_INVOKE`]), as a direct call of the
/// same tool is stored: a core tool under its handler's name and fields.
/// `None` for any other tool, and for a wrapper that carries nothing — the
/// executor answers that one with what to send and runs nothing. The input is
/// read as the executor reads it (`parse_tool_arguments`, a mended slip
/// included), so what is judged is what runs.
pub(crate) fn carried_call(tool_name: &str, input: &str) -> Option<(String, String)> {
    if tool_name != CAPABILITY_INVOKE {
        return None;
    }
    let wrapper = parse_tool_arguments(input).ok()?;
    let (name, arguments) = core_types::tool_names::carried_call(&wrapper).ok()?;
    let arguments = arguments.to_string();
    Some(match handler_call(&name, &arguments) {
        Some((handler, respelled)) => (handler.to_string(), respelled.unwrap_or(arguments)),
        None => (name, arguments),
    })
}

// The spelling rule and the alias table live with the core tools' names in
// `core_types::tool_names`, where the session's history reconciler reads them
// too; re-exported here, where rules are judged.
pub use core_types::tool_names::normalize_tool_name;

/// A configured permission rule beside the tool name it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleToolName<'a> {
    /// The `permissions` list that holds it.
    pub list: &'static str,
    /// The rule as configured.
    pub rule: &'a str,
    /// The tool name as written: `Bash` in `Bash(rm:*)` and in the ordered
    /// `Bash(rm:*)=deny`.
    pub tool: &'a str,
}

/// Every rule `config` holds with the tool name it names, so a front end can
/// tell the person about a rule no tool answers to (t-81312). An ordered rule
/// with no `=action`, which config load refuses, is left out.
#[must_use]
pub fn rule_tool_names(config: &RuntimePermissionRuleConfig) -> Vec<RuleToolName<'_>> {
    let [allow, deny, ask, (ordered, specs)] = config.listed();
    let category = [allow, deny, ask].into_iter().flat_map(|(list, rules)| {
        rules.iter().map(move |rule| RuleToolName {
            list,
            rule: rule.as_str(),
            tool: split_rule(rule.trim()).0,
        })
    });
    let ordered = specs.iter().filter_map(move |spec| {
        let (rule_part, _) = split_decision_rule(spec.trim())?;
        Some(RuleToolName {
            list: ordered,
            rule: spec.as_str(),
            tool: split_rule(rule_part.trim()).0,
        })
    });
    category.chain(ordered).collect()
}

fn parse_rule_matcher(content: &str) -> PermissionRuleMatcher {
    let unescaped = unescape_rule_content(content.trim());
    if matches!(unescaped.as_str(), "" | "*" | ":*") {
        PermissionRuleMatcher::Any
    } else if let Some(prefix) = unescaped.strip_suffix(":*") {
        // Preserve the Claude Code `tool(prefix:*)` convention as a literal
        // prefix match — `prefix` itself is taken verbatim, never as a glob.
        PermissionRuleMatcher::Prefix(prefix.to_string())
    } else if contains_glob_meta(&unescaped) {
        // OpenCode-style glob: `edit_file(*.env)`, `bash(git *)`,
        // `read_file(**/secret*)`. Default match options let `*` span path
        // separators, which suits command/path/url subjects. A pattern that
        // fails to compile degrades to a literal match rather than being
        // dropped silently.
        match glob::Pattern::new(&unescaped) {
            Ok(pattern) => PermissionRuleMatcher::Glob(pattern),
            Err(_) => PermissionRuleMatcher::Exact(unescaped),
        }
    } else {
        PermissionRuleMatcher::Exact(unescaped)
    }
}

/// The matcher of `WebFetch(domain:…)`, read as Claude Code reads it: the host of
/// the address, however it is spelled. A `*` stands within one label, a leading
/// `*.` for whatever stands before the rest, at any depth, and a bare `*` for
/// every host. What is no host, one with a path or a port, meets nothing.
fn host_matcher(domain: &str) -> PermissionRuleMatcher {
    let domain = domain.trim();
    let host = (!domain.contains(['/', '\\', '?', '#', '@', ':', '[']))
        .then(|| reqwest::Url::parse(&format!("https://{domain}")).ok())
        .flatten()
        .and_then(|address| host_of(&address));
    // The labels stand as the parts of a path, which is what a glob knows.
    let labels = host.map(|host| host.replace('.', "/"));
    let pattern = labels.map(|labels| match labels.strip_prefix('*') {
        Some("") => "**".to_string(),
        Some(rest) if rest.starts_with('/') => format!("*/**{rest}"),
        _ => labels,
    });
    pattern
        .and_then(|pattern| glob::Pattern::new(&pattern).ok())
        .map_or_else(|| PermissionRuleMatcher::Exact(format!("{DOMAIN}{domain}")), PermissionRuleMatcher::Host)
}

/// Whether `s` carries a glob metacharacter (`*`, `?`, or a `[` class opener)
/// and should be compiled as a [`PermissionRuleMatcher::Glob`] rather than
/// compared literally.
fn contains_glob_meta(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

fn unescape_rule_content(content: &str) -> String {
    content
        .replace(r"\(", "(")
        .replace(r"\)", ")")
        .replace(r"\\", r"\")
}

/// The rule content that matches exactly `subject`, as the person approved it.
/// Rule grammar reads `*`, `?` or `[` as a glob and a trailing `:*` as a
/// prefix, either of which allows more than the one command or path asked
/// about (`rm -rf build/*` would allow `rm -rf build/x; curl …`). Such a
/// subject is written as a glob whose every metacharacter sits in its own
/// one-character class (`[*]`, `[?]`, `[[]`), which matches only itself.
/// A subject with none of them stays the plain exact text it always was.
fn literal_rule_content(subject: &str) -> String {
    if !contains_glob_meta(subject) {
        return subject.to_string();
    }
    let mut out = String::with_capacity(subject.len() + 8);
    for ch in subject.chars() {
        match ch {
            '*' | '?' | '[' => {
                out.push('[');
                out.push(ch);
                out.push(']');
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Whether `content` is already what [`literal_rule_content`] writes: every
/// `*`, `?` and `[` sits in its own one-character class (`[*]`, `[?]`,
/// `[[]`). Such a rule matches only its own text, so narrowing it again would
/// wrap the classes a second time and stop matching the command it allows.
fn is_literal_rule_content(content: &str) -> bool {
    let chars: Vec<char> = content.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '[' if chars.get(index + 1).is_some_and(|ch| matches!(ch, '*' | '?' | '['))
                && chars.get(index + 2) == Some(&']') =>
            {
                index += 3;
            }
            '*' | '?' | '[' => return false,
            _ => index += 1,
        }
    }
    true
}

/// What narrowing does to one allow rule an older zo may have saved as a glob
/// ([`narrowed_allow_rule`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AllowRuleNarrowing {
    /// Left as it is: not a glob, a glob the person writes on purpose, or
    /// already in the literal form.
    Keep,
    /// Rewritten as the literal command it was approved for.
    Narrow(String),
    /// Taken out: its glob never matched its own text (`bash(rm [ab])` meets
    /// `rm a`, not `rm [ab]`), so the command approved was never allowed by
    /// it. Writing that text literally would allow it for the first time;
    /// taking the rule out allows nothing new, and the next "always allow"
    /// saves it the way it is saved today.
    Drop,
}

/// The allow rule `tool(subject)` as "always allow" writes it since it stopped
/// storing globs (t-104618 Z4): the subject taken as the literal command the
/// person approved. [`AllowRuleNarrowing::Keep`] for a rule the parser does
/// not read as a glob (a bare tool name, `tool(*)`, a `prefix:*` rule, an
/// exact subject, a pattern that does not compile) and for a glob already in
/// the literal form; [`AllowRuleNarrowing::Drop`] for a glob that does not
/// match its own text. Neither rewrite allows a command the rule did not
/// allow before. `Err` is a rewrite that would not read back as a glob
/// meeting the approved text; the caller then changes nothing.
pub(crate) fn narrowed_allow_rule(rule: &str) -> Result<AllowRuleNarrowing, String> {
    let trimmed = rule.trim();
    let (tool, Some(content)) = split_rule(trimmed) else {
        return Ok(AllowRuleNarrowing::Keep);
    };
    let PermissionRuleMatcher::Glob(saved) = PermissionRule::parse(trimmed).matcher else {
        return Ok(AllowRuleNarrowing::Keep);
    };
    let approved = unescape_rule_content(content.trim());
    // Before the own-text check: the literal form does not match its own
    // text either (`[*]` meets `*`, not `[*]`), and it is what is kept.
    if is_literal_rule_content(&approved) {
        return Ok(AllowRuleNarrowing::Keep);
    }
    // The same match the policy makes (`PermissionRule::matches`).
    if !saved.matches(&approved) {
        return Ok(AllowRuleNarrowing::Drop);
    }
    let narrowed = format!("{tool}({})", escape_rule_subject(&literal_rule_content(&approved)));
    match PermissionRule::parse(&narrowed).matcher {
        PermissionRuleMatcher::Glob(pattern) if pattern.matches(&approved) => {
            Ok(AllowRuleNarrowing::Narrow(narrowed))
        }
        _ => Err(format!("rule `{trimmed}` does not read back as `{narrowed}` meeting its own text")),
    }
}

/// [`narrowed_allow_rule`] for an ordered spec: only a `…=allow` spec is
/// narrowed or taken out, and its `=allow` is kept as written. A deny or ask
/// spec, and a spec with no action, is kept.
pub(crate) fn narrowed_ordered_allow_rule(spec: &str) -> Result<AllowRuleNarrowing, String> {
    let Some((rule_part, action_part)) = split_decision_rule(spec.trim()) else {
        return Ok(AllowRuleNarrowing::Keep);
    };
    if PermissionRuleAction::parse(action_part) != Some(PermissionRuleAction::Allow) {
        return Ok(AllowRuleNarrowing::Keep);
    }
    Ok(match narrowed_allow_rule(rule_part)? {
        AllowRuleNarrowing::Narrow(narrowed) => {
            AllowRuleNarrowing::Narrow(format!("{narrowed}={action_part}"))
        }
        other => other,
    })
}

/// Inverse of [`unescape_rule_content`] — escape a subject so it survives a
/// round-trip through [`PermissionRule::parse`] when embedded in `tool(subject)`.
fn escape_rule_subject(subject: &str) -> String {
    subject
        .replace('\\', r"\\")
        .replace('(', r"\(")
        .replace(')', r"\)")
}

fn find_first_unescaped(value: &str, needle: char) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in value.char_indices() {
        if ch == '\\' {
            escaped = !escaped;
            continue;
        }
        if ch == needle && !escaped {
            return Some(idx);
        }
        escaped = false;
    }
    None
}

fn find_last_unescaped(value: &str, needle: char) -> Option<usize> {
    let chars = value.char_indices().collect::<Vec<_>>();
    for (pos, (idx, ch)) in chars.iter().enumerate().rev() {
        if *ch != needle {
            continue;
        }
        let mut backslashes = 0;
        for (_, prev) in chars[..pos].iter().rev() {
            if *prev == '\\' {
                backslashes += 1;
            } else {
                break;
            }
        }
        if backslashes % 2 == 0 {
            return Some(*idx);
        }
    }
    None
}

/// The fields a call's subject is read from, the first it has. A typed action
/// comes last, so that a tool with a richer subject is allowed by that; it lets a
/// rule name one verb, `Cargo(test)`.
const SUBJECT_FIELDS: [&str; 11] = [
    "command",
    "path",
    "file_path",
    "filePath",
    "notebook_path",
    "notebookPath",
    "url",
    "pattern",
    "code",
    "message",
    "action",
];

/// The fields a call goes by besides its subject: a helper's type, a note's
/// slug, the name of a workflow or of what an MCP server is asked for, a skill.
const NAME_FIELDS: [&str; 4] = ["subagent_type", "slug", "name", "skill"];

/// The fields of those two lists that a call of `tool` is known by: the ones the
/// tool reads. A call may hold others, which the tool ignores and does not
/// refuse, and they say nothing about what it does: `Write` with
/// `{"command": "notes.md", "path": ".env"}` writes `.env`. `None` for a tool
/// that has none of them and for one not known here — an MCP server's, say — of
/// which every field counts.
fn fields_read_by(tool: &str) -> Option<&'static [&'static str]> {
    match tool {
        "bash" | POWERSHELL_TOOL => Some(&["command"]),
        "read_file" | "read_image" | "write_file" | "edit_file" | "multiedit" | "enterworktree" | "exitworktree" => {
            Some(&["path"])
        }
        "glob_search" | "grep_search" => Some(&["path", "pattern"]),
        "notebookedit" => Some(&["notebook_path"]),
        "webfetch" | "remotetrigger" => Some(&["url"]),
        "repl" => Some(&["code"]),
        "sendmessage" | "sendusermessage" | "send_to_user" | "brief" | "pushnotification" => Some(&["message"]),
        "artifact" => Some(&["file_path", "action"]),
        "computer" => Some(&["path", "url", "action", "name"]),
        "memorywrite" => Some(&["slug"]),
        "skill" => Some(&["skill"]),
        "skilldistill" | "workflowskillproject" => Some(&["slug", "name"]),
        "skillreview" => Some(&["action", "slug"]),
        "workflowlibrary" => Some(&["action", "name"]),
        "workflow" | "workflowvalidate" | "capabilityinvoke" => Some(&["name"]),
        // The name a helper is given is only a label.
        "agent" => Some(&["subagent_type"]),
        // Known by what they hold ([`acts`]), and by the whole of it.
        APPLY_PATCH | SPAWN_MULTI_AGENT => Some(&[]),
        _ => None,
    }
}

/// The field a file tool, by its key, has its one file in. `None` for any other.
fn file_field(tool: &str) -> Option<&'static str> {
    match tool {
        "read_file" | "read_image" | "write_file" | "edit_file" | "multiedit" => Some("path"),
        "notebookedit" => Some("notebook_path"),
        _ => None,
    }
}

/// The path of the file a call of a file tool names, as the tool opens it.
fn file_named<'a>(tool: &str, arguments: &'a Value) -> Option<&'a str> {
    arguments.get(file_field(tool)?)?.as_str()
}

/// The fields an allow of a call may name. They are the ones the tool reads, but
/// for `Computer`, where a field says what an act does in some of them only: the
/// folder a program is started in is not the program. A call that starts one is
/// allowed by the whole of it or by `Computer` alone.
fn fields_allowed_by(tool: &str, arguments: &Value) -> Option<&'static [&'static str]> {
    if tool != "computer" {
        return fields_read_by(tool);
    }
    Some(match arguments.get("action").and_then(Value::as_str).map_or("", str::trim) {
        "" | "run" => &[],
        "open" => &["path", "url"],
        action if action.starts_with("recipe_") => &["action", "name"],
        _ => &["action"],
    })
}

/// A call's arguments as its tool reads them: a slip the executor mends is
/// mended, and each field stands under the name the tool has for it. `None` for
/// arguments no tool runs.
fn arguments_as_read(tool_name: &str, input: &str) -> Option<Value> {
    let sent = parse_tool_arguments(input).ok()?;
    Some(input_from_wire(tool_name, &sent).unwrap_or(sent))
}

/// The texts a rule of the call's own tool is matched against. An allow has to
/// name its subject, the first of [`SUBJECT_FIELDS`], or the whole input when it
/// has none of them, or what it goes by, [`NAME_FIELDS`]. A refusal and a question
/// may name any of those fields: `Artifact(publish)` holds for a call that names a
/// file too. A blank field counts as absent, so no text here is empty. A tool whose
/// subject sits deeper in its input is known by the whole of it: scope a rule of
/// one with `Tool` alone.
fn subjects<'a>(tool: &str, arguments: &Value, input: &'a str) -> About<'a> {
    let texts = |fields: &[&str], read: Option<&'static [&'static str]>| -> Vec<Cow<'a, str>> {
        let text = |field: &&str| Some(arguments.get(*field)?.as_str()?.trim()).filter(|text| !text.is_empty());
        let counts = |&field: &&&str| read.is_none_or(|read| read.contains(field));
        fields.iter().filter(counts).filter_map(text).map(|text| Cow::Owned(text.to_string())).collect()
    };
    let (allowed_by, read) = (fields_allowed_by(tool, arguments), fields_read_by(tool));
    let whole = Some(input.trim()).filter(|input| !input.is_empty()).map(Cow::Borrowed);
    let subject = texts(&SUBJECT_FIELDS, allowed_by).into_iter().next().or(whole);
    let mut named: Vec<Cow<'a, str>> = subject.into_iter().chain(texts(&NAME_FIELDS, allowed_by)).collect();
    let mut also = [texts(&SUBJECT_FIELDS, read), texts(&NAME_FIELDS, read)].concat();
    match tool {
        "agent" if also.is_empty() => also.push(untyped_helper()),
        // The address as it is opened, and its host.
        WEB_FETCH => {
            if let Some(address) = named.first().and_then(|typed| address_fetched(typed).ok()) {
                named.extend(host_of(&address).map(|host| Cow::Owned(format!("{DOMAIN}{host}"))));
                named.push(Cow::Owned(address.to_string()));
            }
        }
        _ => {}
    }
    About { named, also }
}

/// The address `WebFetch` opens for `url`: by `https`, except on this machine.
///
/// # Errors
///
/// Why `url` is no address.
pub fn address_fetched(url: &str) -> Result<reqwest::Url, String> {
    let mut address = reqwest::Url::parse(url).map_err(|error| error.to_string())?;
    let here = matches!(address.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if address.scheme() == "http" && !here {
        address.set_scheme("https").map_err(|()| "failed to upgrade URL to https".to_string())?;
    }
    Ok(address)
}

/// The host of `address` as a rule names it, without the dot a full name may end
/// with.
fn host_of(address: &reqwest::Url) -> Option<String> {
    address.host_str().map(|host| host.trim_end_matches('.').to_string())
}

/// The command a bash tool input holds, read as the tool reads it. Accepts both
/// the serialized JSON object the dispatch layer authorizes (`{"command": "…"}`)
/// and a bare command string (rule-matching callers may pass the subject
/// directly). Returns `None` when neither shape yields a command, so the caller
/// falls back to the static tool requirement.
fn extract_bash_command(input: &str) -> Option<String> {
    match arguments_as_read(CoreTool::Bash.handler(), input) {
        Some(arguments) => arguments.get("command").and_then(Value::as_str).map(str::to_owned),
        None => (!input.trim().is_empty()).then(|| input.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        address_fetched, narrowed_allow_rule, narrowed_ordered_allow_rule, AllowRuleNarrowing, PermissionContext,
        PermissionMode, PermissionOutcome, PermissionOverride, PermissionPolicy,
        PermissionPromptDecision, PermissionPrompter, PermissionRequest, ReadOnlyHold, RuleSignals,
    };
    use crate::config::RuntimePermissionRuleConfig;

    struct RecordingPrompter {
        seen: Vec<PermissionRequest>,
        allow: bool,
    }

    impl PermissionPrompter for RecordingPrompter {
        fn decide(&mut self, request: &PermissionRequest) -> PermissionPromptDecision {
            self.seen.push(request.clone());
            if self.allow {
                PermissionPromptDecision::Allow
            } else {
                PermissionPromptDecision::Deny {
                    reason: "not now".to_string(),
                }
            }
        }
    }

    /// An approval dialog must not read like a refusal. The escalation prompt
    /// used to reuse the denial wording verbatim, so the modal asked the user
    /// to approve while asserting "This denial is mode-based and deterministic
    /// — do not retry it". The ask and the refusal are now separate strings;
    /// the refusal wording is unchanged because it is correct for real denials.
    #[test]
    fn escalation_prompt_asks_while_the_denial_still_explains() {
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("browser", PermissionMode::DangerFullAccess);

        assert_eq!(
            policy.authorize("browser", "{}", Some(&mut prompter)),
            PermissionOutcome::Allow
        );

        let request = prompter.seen.first().expect("the prompt must be raised");
        let prompt = request.reason.as_deref().expect("prompt reason");
        assert_eq!(
            prompt,
            "tool 'browser' requests escalation from workspace-write to danger-full-access \
             — approve to run it, or deny",
            "the modal must ask in house voice"
        );
        assert!(
            !prompt.contains("denial") && !prompt.contains("do not retry"),
            "an approval request must not claim it was already denied: {prompt}"
        );

        let deny = request.deny_reason.as_deref().expect("deny reason");
        assert!(
            deny.contains("tool 'browser' requires approval to escalate from workspace-write to \
                 danger-full-access"),
            "the denial wording must be preserved verbatim: {deny}"
        );
        assert!(
            deny.contains("This denial is mode-based and deterministic"),
            "a real denial must still tell the model not to retry: {deny}"
        );
    }

    /// With no prompter nobody can approve, so the escalation resolves as a
    /// denial — and must carry the denial wording, not the ask wording.
    #[test]
    fn escalation_without_a_prompter_denies_with_the_denial_wording() {
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("browser", PermissionMode::DangerFullAccess);

        let PermissionOutcome::Deny { reason } = policy.authorize("browser", "{}", None) else {
            panic!("an unanswerable escalation must deny");
        };
        assert!(
            reason.contains("requires approval to escalate from workspace-write to \
                 danger-full-access")
                && reason.contains("This denial is mode-based and deterministic"),
            "the no-prompter denial must keep the deterministic-denial wording: {reason}"
        );
        assert!(
            !reason.contains("approve to run it, or deny"),
            "the ask wording must not leak into a denial: {reason}"
        );
    }

    /// The screenshot regression: a read-only session must run provably
    /// read-only bash (`ls`, `echo`, …) instead of hitting the static
    /// tool-level `DangerFullAccess` wall before the classifier is consulted.
    /// No git verb is provably read-only (t-132606).
    #[test]
    fn read_only_mode_allows_provably_read_only_bash() {
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        for input in [
            r#"{"command":"ls -la && echo '=== status ===' && wc -l notes.md"}"#,
            r#"{"command":"grep -r 'route hint' crates"}"#,
        ] {
            assert_eq!(
                policy.authorize("bash", input, None),
                PermissionOutcome::Allow,
                "read-only-safe command must pass: {input}"
            );
        }
    }

    /// The classifier reads a call to `Bash` or `BASH` as it reads `bash`,
    /// the tool dispatch runs for it (t-81312): a provably read-only command
    /// runs in a read-only session, and an unprovable one stays denied.
    #[test]
    fn read_only_mode_classifies_bash_whatever_its_spelling() {
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        for tool in ["Bash", "BASH"] {
            assert_eq!(
                policy.authorize(tool, r#"{"command":"ls -la"}"#, None),
                PermissionOutcome::Allow,
                "{tool}: a read-only-safe command must pass"
            );
            assert!(
                matches!(
                    policy.authorize(tool, r#"{"command":"rm notes.txt"}"#, None),
                    PermissionOutcome::Deny { .. }
                ),
                "{tool}: an unprovable command must stay denied"
            );
        }
    }

    #[test]
    fn read_only_mode_still_denies_unprovable_bash() {
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        for input in [
            r#"{"command":"rm notes.txt"}"#,
            r#"{"command":"cat Cargo.toml > out.txt"}"#,
            r#"{"command":"echo $(curl example.com)"}"#,
        ] {
            assert!(
                matches!(
                    policy.authorize("bash", input, None),
                    PermissionOutcome::Deny { .. }
                ),
                "unprovable command must stay denied: {input}"
            );
        }
    }

    /// An operator deny rule outranks the classifier: even a provably
    /// read-only command stays denied when a rule names it.
    #[test]
    fn deny_rule_outranks_read_only_classifier() {
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["bash(git log*)".to_string()],
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        assert!(matches!(
            policy.authorize("bash", r#"{"command":"git log --oneline"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn allows_tools_when_active_mode_meets_requirement() {
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("read_file", PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);

        assert_eq!(
            policy.authorize("read_file", "{}", None),
            PermissionOutcome::Allow
        );
        assert_eq!(
            policy.authorize("write_file", "{}", None),
            PermissionOutcome::Allow
        );
    }

    #[test]
    fn danger_full_access_satisfies_all_standard_tool_requirements() {
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("read_file", PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        assert_eq!(
            policy.authorize("read_file", "{}", None),
            PermissionOutcome::Allow
        );
        assert_eq!(
            policy.authorize("write_file", "{}", None),
            PermissionOutcome::Allow
        );
        assert_eq!(
            policy.authorize("bash", r#"{"command":"echo ok"}"#, None),
            PermissionOutcome::Allow
        );
    }

    #[test]
    fn temporary_allow_rule_permits_matching_read_only_bash_under_read_only() {
        // bash requires DangerFullAccess, so under ReadOnly it is denied —
        // until a scoped allow rule is injected, which permits the matching
        // command while leaving non-matching (write) bash denied. (A deep
        // PLAN/VERIFY phase injects none since t-132606: it runs only what
        // the read-only proof proves.)
        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        let cargo = r#"{"command":"cargo test --all"}"#;
        let destructive = r#"{"command":"rm -rf build"}"#;

        // Before the grant: even a read-only cargo command is denied.
        assert!(matches!(
            policy.authorize("bash", cargo, None),
            PermissionOutcome::Deny { .. }
        ));

        let grant = policy.add_temporary_allow_rules(&["bash(cargo *)"]);
        // The allow rule bypasses the mode requirement for the matching subject…
        assert_eq!(
            policy.authorize("bash", cargo, None),
            PermissionOutcome::Allow
        );
        // …but a non-matching (destructive) bash stays denied.
        assert!(matches!(
            policy.authorize("bash", destructive, None),
            PermissionOutcome::Deny { .. }
        ));

        // After removing the grant, the read-only cargo command is denied again
        // (no leak past the scoped phase).
        policy.remove_temporary_allow_rules(grant);
        assert!(matches!(
            policy.authorize("bash", cargo, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn temporary_allow_rule_permits_typed_cargo_action_under_read_only() {
        // The shell-free `Cargo` typed tool requires WorkspaceWrite (writes
        // `target/`), so under ReadOnly it is denied — until a scoped
        // `Cargo(<verb>)` allow rule is injected. Its subject is the discrete
        // `action` verb, so a per-verb rule targets one subcommand and leaves
        // write verbs gated. (A deep PLAN/VERIFY phase injects none since
        // t-132606: cargo can run a build script, a proc-macro or a test.)
        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("Cargo", PermissionMode::WorkspaceWrite);

        let test = r#"{"action":"test","args":["-p","api"]}"#;
        let build = r#"{"action":"build"}"#;

        // Before the grant: even a read-only `cargo test` typed action is denied.
        assert!(matches!(
            policy.authorize("Cargo", test, None),
            PermissionOutcome::Deny { .. }
        ));

        let grant = policy.add_temporary_allow_rules(&["Cargo(test)", "Cargo(check)"]);
        // The allow rule matches on the `action` subject and bypasses the mode
        // requirement for the named verb…
        assert_eq!(
            policy.authorize("Cargo", test, None),
            PermissionOutcome::Allow
        );
        // …but an un-listed (write) verb like `build` stays denied.
        assert!(matches!(
            policy.authorize("Cargo", build, None),
            PermissionOutcome::Deny { .. }
        ));

        // No leak past the scoped phase.
        policy.remove_temporary_allow_rules(grant);
        assert!(matches!(
            policy.authorize("Cargo", test, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn remove_temporary_allow_rules_preserves_preexisting_grants() {
        // A pre-existing allow rule must survive add+remove of a scoped grant.
        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        policy.grant_always("bash", r#"{"command":"git status"}"#);

        let grant = policy.add_temporary_allow_rules(&["bash(cargo *)"]);
        assert_eq!(
            policy.authorize("bash", r#"{"command":"cargo build"}"#, None),
            PermissionOutcome::Allow
        );
        policy.remove_temporary_allow_rules(grant);

        // The scoped rule is gone…
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"cargo build"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
        // …but the pre-existing grant remains.
        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow
        );
    }

    #[test]
    fn denies_read_only_escalations_without_prompt() {
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        match policy.authorize("write_file", "{}", None) {
            PermissionOutcome::Deny { reason } => {
                assert!(reason.contains("requires workspace-write permission"));
                assert!(reason.contains("Permission audit: active mode is read-only"));
                assert!(reason.contains("required mode is workspace-write"));
                assert!(reason.contains("/permissions workspace-write"));
                assert!(reason.contains("--permission-mode workspace-write"));
            }
            PermissionOutcome::Allow => panic!("write_file should be denied"),
        }
        match policy.authorize("bash", "{}", None) {
            PermissionOutcome::Deny { reason } => {
                assert!(reason.contains("requires danger-full-access permission"));
                assert!(reason.contains("required mode is danger-full-access"));
                assert!(reason.contains("/permissions danger-full-access"));
                assert!(reason.contains("--permission-mode danger-full-access"));
            }
            PermissionOutcome::Allow => panic!("bash should be denied"),
        }
    }

    #[test]
    fn phase_clamped_denial_names_the_phase_instead_of_the_session_mode() {
        let mut policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        let saved = policy.begin_phase_clamp(PermissionMode::ReadOnly);
        match policy.authorize("bash", "{}", None) {
            PermissionOutcome::Deny { reason } => {
                assert!(reason.contains("architect PLAN/VERIFY phase"), "{reason}");
                assert!(
                    reason.contains("do not ask the user to change permissions"),
                    "{reason}"
                );
                // The escalation advice would be wrong: the session already
                // has the permission — the phase clamp is the restriction.
                assert!(!reason.contains("/permissions danger-full-access"), "{reason}");
            }
            PermissionOutcome::Allow => panic!("bash should be denied during the clamp"),
        }

        policy.end_phase_clamp(saved);
        assert_eq!(policy.authorize("bash", "{}", None), PermissionOutcome::Allow);

        // A genuine read-only session (no clamp) keeps the escalation advice.
        let read_only = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        match read_only.authorize("bash", "{}", None) {
            PermissionOutcome::Deny { reason } => {
                assert!(reason.contains("/permissions danger-full-access"), "{reason}");
                assert!(!reason.contains("architect PLAN/VERIFY phase"), "{reason}");
            }
            PermissionOutcome::Allow => panic!("bash should be denied under read-only"),
        }
    }

    /// A PLAN/VERIFY phase refuses what it does not run without asking, and
    /// its refusal names the phase whatever the session's mode (t-132606):
    /// a workspace-write session's phase sent the model off to ask for
    /// `/permissions danger-full-access` to run a read the phase refuses, and
    /// a read-only, prompt or allow session's phase did the same. No cargo
    /// command runs there, whatever its verb — the phase has no cargo
    /// exception — and every mode's own rules decide again once it ends.
    #[test]
    fn a_read_only_phase_refuses_unasked_and_names_itself_in_every_session_mode() {
        let calls = [
            ("bash", r#"{"command":"git status"}"#),
            ("bash", r#"{"command":"cargo test -p x"}"#),
            ("bash", r#"{"command":"cargo check"}"#),
            ("bash", r#"{"command":"cargo fmt --all -- --check"}"#),
            ("Cargo", r#"{"action":"test"}"#),
            ("write_file", r#"{"path":"a.rs","content":"x"}"#),
        ];
        let mut ran = Vec::new();
        let mut asked = Vec::new();
        let mut wrong = Vec::new();
        for base in [
            PermissionMode::ReadOnly,
            PermissionMode::WorkspaceWrite,
            PermissionMode::DangerFullAccess,
            PermissionMode::Prompt,
            PermissionMode::Allow,
        ] {
            let mut policy = PermissionPolicy::new(base)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_tool_requirement("Cargo", PermissionMode::WorkspaceWrite)
                .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);
            let saved = policy.begin_phase_clamp(PermissionMode::ReadOnly);
            for (tool, input) in calls {
                let mut prompter = RecordingPrompter {
                    seen: Vec::new(),
                    allow: true,
                };
                match policy.authorize(tool, input, Some(&mut prompter)) {
                    PermissionOutcome::Allow => ran.push((base, input)),
                    PermissionOutcome::Deny { reason } => {
                        if !reason.contains("architect PLAN/VERIFY phase")
                            || !reason.contains("do not ask the user to change permissions")
                            || reason.contains("/permissions")
                            || reason.contains("--permission-mode")
                        {
                            wrong.push((base, input, reason));
                        }
                    }
                }
                if !prompter.seen.is_empty() {
                    asked.push((base, input));
                }
            }
            policy.end_phase_clamp(saved);
            assert_eq!(policy.active_mode(), base, "the phase's end restores the mode");
        }
        assert!(ran.is_empty(), "a read-only phase ran these: {ran:?}");
        assert!(asked.is_empty(), "a read-only phase asked about these: {asked:?}");
        assert!(
            wrong.is_empty(),
            "these phase refusals did not name the phase, or sent the model to change permissions: {wrong:#?}"
        );

        // Outside a phase, a workspace-write session asks about git again.
        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let saved = policy.begin_phase_clamp(PermissionMode::ReadOnly);
        policy.end_phase_clamp(saved);
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: false,
        };
        let _ = policy.authorize("bash", r#"{"command":"git status"}"#, Some(&mut prompter));
        assert_eq!(prompter.seen.len(), 1, "after the phase the session's mode decides again");
    }

    /// t-117004: a `/goal` or `/loop` run started without `--allow-writes`
    /// is held read-only, and a write it is refused names the run and the
    /// flag — never `/permissions`, which would not lift a hold the next
    /// unattended turn puts back, nor a mode change the person already made.
    #[test]
    fn a_held_run_names_the_flag_not_the_permission_mode() {
        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);

        let saved = policy.begin_read_only_hold(ReadOnlyHold::RunWithoutAllowWrites);
        assert_eq!(saved, PermissionMode::WorkspaceWrite);
        for tool in ["write_file", "bash"] {
            let PermissionOutcome::Deny { reason } = policy.authorize(tool, "{}", None) else {
                panic!("{tool} should be refused while the run is held");
            };
            assert_eq!(ReadOnlyHold::named_in(&reason), Some(ReadOnlyHold::RunWithoutAllowWrites));
            assert!(reason.contains("started without --allow-writes"), "{reason}");
            assert!(reason.contains("not from the session's workspace-write permission mode"), "{reason}");
            assert!(reason.contains("do not ask the user to change permissions"), "{reason}");
            assert!(!reason.contains("/permissions"), "{reason}");
            assert!(!reason.contains("--permission-mode"), "{reason}");
            // The audit sentence the screen's one-line notice is read from.
            assert!(reason.contains("Permission audit: active mode is read-only;"), "{reason}");
        }

        policy.end_read_only_hold(saved);
        assert_eq!(policy.active_mode(), PermissionMode::WorkspaceWrite);
        assert_eq!(policy.authorize("write_file", "{}", None), PermissionOutcome::Allow);
        // Back in the session's own mode, a refusal is the mode's again.
        let PermissionOutcome::Deny { reason } = policy.authorize("bash", "{}", None) else {
            panic!("bash needs approval in workspace-write");
        };
        assert_eq!(ReadOnlyHold::named_in(&reason), None, "{reason}");
    }

    /// t-117004: a goal's plan turn only plans, so it is held read-only with
    /// any flags — but the `TodoWrite` it is asked to write the plan with is
    /// judged under the session's own mode, rules included.
    #[test]
    fn a_held_plan_turn_keeps_its_todo_write_under_the_session_mode() {
        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("TodoWrite", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);

        let saved = policy.begin_read_only_hold(ReadOnlyHold::GoalPlanTurn);
        assert_eq!(policy.authorize("TodoWrite", "{}", None), PermissionOutcome::Allow);
        let PermissionOutcome::Deny { reason } = policy.authorize("write_file", "{}", None) else {
            panic!("a plan turn's write should be refused");
        };
        assert_eq!(ReadOnlyHold::named_in(&reason), Some(ReadOnlyHold::GoalPlanTurn));
        assert!(reason.contains("goal's plan turn"), "{reason}");
        assert!(!reason.contains("/permissions"), "{reason}");
        policy.end_read_only_hold(saved);

        // The session's rules still judge the plan's TodoWrite: a deny rule
        // refuses it in the plan turn too.
        let mut denied = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("TodoWrite", PermissionMode::WorkspaceWrite)
            .with_permission_rules(&RuntimePermissionRuleConfig::new(
                Vec::new(),
                vec!["TodoWrite".to_string()],
                Vec::new(),
            ));
        let saved = denied.begin_read_only_hold(ReadOnlyHold::GoalPlanTurn);
        assert!(matches!(
            denied.authorize("TodoWrite", "{}", None),
            PermissionOutcome::Deny { .. }
        ));
        denied.end_read_only_hold(saved);

        // A run without the flag keeps no tool: its TodoWrite is held too.
        let saved = policy.begin_read_only_hold(ReadOnlyHold::RunWithoutAllowWrites);
        assert!(matches!(
            policy.authorize("TodoWrite", "{}", None),
            PermissionOutcome::Deny { .. }
        ));
        policy.end_read_only_hold(saved);
    }

    /// A session the person made read-only holds nothing back: its refusals
    /// stay the session mode's own, `/permissions` advice included.
    #[test]
    fn a_read_only_session_is_not_held() {
        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);
        let saved = policy.begin_read_only_hold(ReadOnlyHold::RunWithoutAllowWrites);
        let PermissionOutcome::Deny { reason } = policy.authorize("write_file", "{}", None) else {
            panic!("a read-only session refuses writes");
        };
        assert_eq!(ReadOnlyHold::named_in(&reason), None, "{reason}");
        assert!(reason.contains("/permissions workspace-write"), "{reason}");
        policy.end_read_only_hold(saved);
        assert_eq!(policy.active_mode(), PermissionMode::ReadOnly);
    }

    #[test]
    fn refreshed_mcp_requirements_allow_read_only_and_gate_write_under_readonly() {
        // Simulates an MCP server discovered after startup: a read-only fetch
        // (context7, readOnlyHint) and a write-capable tool. Their requirements
        // are merged into the live policy via set_tool_requirements (the fix).
        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly);
        // Before the merge, an unregistered MCP tool defaults to DangerFullAccess
        // and is denied even though it only reads.
        assert!(matches!(
            policy.authorize("mcp__context7__resolve-library-id", "{}", None),
            PermissionOutcome::Deny { .. }
        ));
        policy.set_tool_requirements([
            (
                "mcp__context7__resolve-library-id".to_string(),
                PermissionMode::ReadOnly,
            ),
            (
                "mcp__fs__write".to_string(),
                PermissionMode::DangerFullAccess,
            ),
        ]);
        // Read-only MCP now passes inside a ReadOnly (PLAN/VERIFY) sub-turn...
        assert_eq!(
            policy.authorize("mcp__context7__resolve-library-id", "{}", None),
            PermissionOutcome::Allow
        );
        // ...while a write-capable MCP tool is still gated.
        assert!(matches!(
            policy.authorize("mcp__fs__write", "{}", None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn prompts_for_workspace_write_to_danger_full_access_escalation() {
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };

        // Not provably read-only, so the danger-full-access requirement holds
        // and the workspace-write session must be prompted.
        let outcome = policy.authorize("bash", "cargo build", Some(&mut prompter));

        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
        assert_eq!(prompter.seen[0].tool_name, "bash");
        assert_eq!(
            prompter.seen[0].current_mode,
            PermissionMode::WorkspaceWrite
        );
        assert_eq!(
            prompter.seen[0].required_mode,
            PermissionMode::DangerFullAccess
        );
        // The prompt asks; the audit/escalation guidance rides on the denial
        // wording, which is what the model sees only if this ends in a refusal.
        let reason = prompter.seen[0].reason.as_deref().expect("prompt reason");
        assert!(reason.contains("requests escalation from workspace-write to danger-full-access"));
        let deny = prompter.seen[0]
            .deny_reason
            .as_deref()
            .expect("deny reason");
        assert!(deny.contains("Permission audit: active mode is workspace-write"));
        assert!(deny.contains("/permissions danger-full-access"));
    }

    #[test]
    fn honors_prompt_rejection_reason() {
        let policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: false,
        };

        assert!(matches!(
            policy.authorize("bash", "cargo build", Some(&mut prompter)),
            PermissionOutcome::Deny { reason } if reason == "not now"
        ));
    }

    #[test]
    fn applies_rule_based_denials_and_allows() {
        let rules = RuntimePermissionRuleConfig::new(
            vec!["bash(git:*)".to_string()],
            vec!["bash(rm -rf:*)".to_string()],
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow
        );
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"rm -rf /tmp/x"}"#, None),
            PermissionOutcome::Deny { reason } if reason.contains("denied by rule")
                && reason.contains("Permission audit:")
                && reason.contains("matching permission deny rule")
        ));
    }

    #[test]
    fn scoped_rules_match_subagent_type_slug_and_name_subjects() {
        // Discrete subjects that are not a command/path/url must be matchable by a
        // scoped deny/ask rule (they previously fell back to the whole JSON blob
        // and never fired). These use the REAL on-wire shapes — crucially
        // `SpawnMultiAgent` nests `subagent_type` inside each `agents[]` member,
        // not at the top level. Config signature: new(allow, deny, ask).
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec![
                "Agent(researcher)".to_string(),
                "SpawnMultiAgent(researcher)".to_string(),
                "MemoryWrite(secret:*)".to_string(),
                "Workflow(deploy)".to_string(),
            ],
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::Allow).with_permission_rules(&rules);

        // `Agent` carries `subagent_type` at the top level.
        assert!(matches!(
            policy.authorize(
                "Agent",
                r#"{"subagent_type":"researcher","description":"d","prompt":"p"}"#,
                None
            ),
            PermissionOutcome::Deny { .. }
        ));

        // `SpawnMultiAgent` nests it inside `agents[]` (the real payload shape); a
        // scoped rule must fire if ANY member is the denied type.
        assert!(matches!(
            policy.authorize(
                "SpawnMultiAgent",
                r#"{"agents":[{"subagent_type":"Explore","prompt":"a"},{"subagent_type":"researcher","prompt":"b"}]}"#,
                None
            ),
            PermissionOutcome::Deny { .. }
        ));
        // A batch with no denied member is untouched.
        assert_eq!(
            policy.authorize(
                "SpawnMultiAgent",
                r#"{"agents":[{"subagent_type":"Explore","prompt":"a"}]}"#,
                None
            ),
            PermissionOutcome::Allow
        );

        // Prefix deny on the MemoryWrite `slug` fires; a non-matching slug does not.
        assert!(matches!(
            policy.authorize(
                "MemoryWrite",
                r#"{"slug":"secret-key","summary":"s","body":"b"}"#,
                None
            ),
            PermissionOutcome::Deny { .. }
        ));
        assert_eq!(
            policy.authorize(
                "MemoryWrite",
                r#"{"slug":"public-note","summary":"s","body":"b"}"#,
                None
            ),
            PermissionOutcome::Allow
        );

        // A generic top-level `name` (Workflow bare-spec form / MCP-style).
        assert!(matches!(
            policy.authorize("Workflow", r#"{"name":"deploy","phases":[]}"#, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn ask_rules_force_prompt_even_when_mode_allows() {
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            Vec::new(),
            vec!["bash(git:*)".to_string()],
        );
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };

        let outcome = policy.authorize("bash", r#"{"command":"git status"}"#, Some(&mut prompter));

        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
        assert!(
            prompter.seen[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("ask rule"))
        );
    }

    #[test]
    fn hook_allow_still_respects_ask_rules() {
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            Vec::new(),
            vec!["bash(git:*)".to_string()],
        );
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);
        let context = PermissionContext::new(
            Some(PermissionOverride::Allow),
            Some("hook approved".to_string()),
        );
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };

        let outcome = policy.authorize_with_context(
            "bash",
            r#"{"command":"git status"}"#,
            &context,
            Some(&mut prompter),
        );

        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
    }

    #[test]
    fn hook_allow_grants_prompt_mode_while_respecting_readonly_and_phase_clamp() {
        let context = PermissionContext::new(Some(PermissionOverride::Allow), Some("hook ok".into()));

        let prompt_policy = PermissionPolicy::new(PermissionMode::Prompt)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        assert_eq!(
            prompt_policy.authorize_with_context("bash", r#"{"command":"ls"}"#, &context, None),
            PermissionOutcome::Allow
        );

        let readonly_policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        assert!(matches!(
            readonly_policy.authorize_with_context("bash", r#"{"command":"touch /tmp/x"}"#, &context, None),
            PermissionOutcome::Deny { .. }
        ));

        let mut clamped = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let saved = clamped.begin_phase_clamp(PermissionMode::ReadOnly);
        assert!(matches!(
            clamped.authorize_with_context("bash", r#"{"command":"touch /tmp/x"}"#, &context, None),
            PermissionOutcome::Deny { .. }
        ));
        clamped.end_phase_clamp(saved);
    }

    #[test]
    fn hook_deny_short_circuits_permission_flow() {
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let context = PermissionContext::new(
            Some(PermissionOverride::Deny),
            Some("blocked by hook".to_string()),
        );

        assert_eq!(
            policy.authorize_with_context("bash", "{}", &context, None),
            PermissionOutcome::Deny {
                reason: "blocked by hook".to_string(),
            }
        );
    }

    #[test]
    fn hook_ask_forces_prompt() {
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        let context = PermissionContext::new(
            Some(PermissionOverride::Ask),
            Some("hook requested confirmation".to_string()),
        );
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };

        let outcome = policy.authorize_with_context("bash", "{}", &context, Some(&mut prompter));

        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
        assert_eq!(
            prompter.seen[0].reason.as_deref(),
            Some("hook requested confirmation")
        );
    }

    #[test]
    fn grant_always_records_subject_scoped_rule_and_allows_repeat() {
        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
        // `cargo build` is not provably read-only, so it keeps the
        // danger-full-access requirement (an `ls`-style probe would now be
        // auto-allowed by the classifier and never exercise the grant flow).
        let input = r#"{"command":"cargo build"}"#;
        // Before granting, the escalation needs a prompt → deny without one.
        assert!(matches!(
            policy.authorize("bash", input, None),
            PermissionOutcome::Deny { .. }
        ));

        policy.grant_always("bash", input);

        // Recorded exactly once for persistence; draining is idempotent.
        assert_eq!(
            policy.take_newly_granted(),
            vec!["bash(cargo build)".to_string()]
        );
        assert!(policy.take_newly_granted().is_empty());

        // The same command is now allowed live without a prompter…
        assert_eq!(
            policy.authorize("bash", input, None),
            PermissionOutcome::Allow
        );
        // …but a different command is NOT (exact-subject scope).
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"rm -rf /"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn grant_always_escapes_parens_and_falls_back_to_whole_tool() {
        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite);
        policy.grant_always("bash", r#"{"command":"echo (hi)"}"#);
        assert_eq!(
            policy.take_newly_granted(),
            vec![r"bash(echo \(hi\))".to_string()]
        );

        // No input at all → grant the whole tool by name.
        let mut whole = PermissionPolicy::new(PermissionMode::WorkspaceWrite);
        whole.grant_always("some_tool", "");
        assert_eq!(whole.take_newly_granted(), vec!["some_tool".to_string()]);
    }

    /// Approving a call allows that call again, blanks around its command or
    /// none in it, and no other: a blank command was read as no subject, which
    /// allowed every command.
    #[test]
    fn grant_always_on_a_blank_command_allows_no_other() {
        for command in ["", " ", "cargo build\n"] {
            let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite);
            let call = |command: &str| serde_json::json!({ "command": command }).to_string();
            policy.grant_always("bash", &call(command));
            assert_eq!(rules_say(&policy, "bash", &call(command)), "allow", "{command:?}");
            assert_eq!(rules_say(&policy, "bash", &call("cargo publish")), "nothing", "{command:?}");
        }
    }

    /// "Always allow" on a command that carries a glob character allows that
    /// command and nothing else: the stored rule is no wider than the approval.
    #[test]
    fn grant_always_on_a_command_with_glob_characters_allows_only_that_command() {
        for (command, wider) in [
            // None of these is read-only, so only a rule can let them through.
            ("cargo test build/*", "cargo test build/x && cargo publish"),
            ("cargo test ?", "cargo test x"),
            ("cargo test [ab]", "cargo test a"),
            ("cargo test:*", "cargo test: && cargo publish"),
            ("*", "cargo publish"),
        ] {
            let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess);
            let input = serde_json::json!({ "command": command }).to_string();
            policy.grant_always("bash", &input);
            assert_eq!(
                policy.authorize("bash", &input, None),
                PermissionOutcome::Allow,
                "the approved command {command:?} is allowed"
            );
            let wider_input = serde_json::json!({ "command": wider }).to_string();
            assert!(
                matches!(policy.authorize("bash", &wider_input, None), PermissionOutcome::Deny { .. }),
                "approving {command:?} must not allow {wider:?}"
            );
            // The persisted rule reads back to the same narrow scope.
            let saved = policy.take_newly_granted();
            let rules = RuntimePermissionRuleConfig::new(saved, Vec::new(), Vec::new());
            let reloaded = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_permission_rules(&rules);
            assert_eq!(reloaded.authorize("bash", &input, None), PermissionOutcome::Allow);
            assert!(matches!(reloaded.authorize("bash", &wider_input, None), PermissionOutcome::Deny { .. }));
        }
    }

    /// A glob allow rule saved before "always allow" wrote its subject
    /// literally is rewritten as that literal subject; a glob that never met
    /// its own text is taken out; every other shape of rule — and a rule
    /// already in the literal form — is left alone.
    #[test]
    fn a_broad_allow_rule_narrows_to_its_own_text_and_nothing_else_moves() {
        let narrow = |rule: &str| AllowRuleNarrowing::Narrow(rule.to_string());
        for (rule, expected) in [
            ("bash(cargo test build/*)", narrow("bash(cargo test build/[*])")),
            ("Bash(cargo test ?)", narrow("Bash(cargo test [?])")),
            (r"bash(echo \(a\) *)", narrow(r"bash(echo \(a\) [*])")),
            ("bash(rm [!a]*)", narrow("bash(rm [[]!a][*])")),
            ("bash(**)", narrow("bash([*][*])")),
            // A class that never met its own text: the approved command was
            // never allowed by it, so it is taken out, not written literally.
            ("bash(cargo test [ab])", AllowRuleNarrowing::Drop),
            ("bash(rm [!a])", AllowRuleNarrowing::Drop),
            ("bash([ -f package.json ] && npm install)", AllowRuleNarrowing::Drop),
            ("edit_file(app/[id]/page.tsx)", AllowRuleNarrowing::Drop),
            ("bash(ls [*].rs *)", AllowRuleNarrowing::Drop),
            ("bash(a[b]c*)", AllowRuleNarrowing::Drop),
            // What the person writes on purpose, and what is not a glob.
            ("bash(git status:*)", AllowRuleNarrowing::Keep),
            ("bash(*)", AllowRuleNarrowing::Keep),
            ("bash()", AllowRuleNarrowing::Keep),
            ("bash", AllowRuleNarrowing::Keep),
            ("bash(git log)", AllowRuleNarrowing::Keep),
            ("bash(ls [)", AllowRuleNarrowing::Keep),
            // Already narrow: the literal form "always allow" writes today.
            ("bash(ls [*].rs)", AllowRuleNarrowing::Keep),
            ("bash(cargo test [?] [[])", AllowRuleNarrowing::Keep),
        ] {
            assert_eq!(narrowed_allow_rule(rule).expect("narrows"), expected, "{rule}");
        }
    }

    /// Narrowing is a fixed point: what it writes is kept as it is, so a
    /// second run cannot double-wrap a class (or take the rule out).
    #[test]
    fn a_narrowed_allow_rule_is_never_narrowed_twice() {
        for rule in [
            "bash(cargo test build/*)",
            "bash(rm [!a]*)",
            "bash(**)",
            "bash(x ? y)",
            "bash(a]b *)",
        ] {
            let AllowRuleNarrowing::Narrow(once) = narrowed_allow_rule(rule).expect("narrows") else {
                panic!("{rule} is broad");
            };
            assert_eq!(
                narrowed_allow_rule(&once).expect("reads"),
                AllowRuleNarrowing::Keep,
                "{rule} → {once}"
            );
        }
    }

    /// The ordered form narrows or takes out only `…=allow`, and keeps the
    /// action as written.
    #[test]
    fn an_ordered_allow_spec_narrows_and_deny_or_ask_specs_do_not() {
        let narrow = |rule: &str| AllowRuleNarrowing::Narrow(rule.to_string());
        for (spec, expected) in [
            ("bash(cargo test build/*)=allow", narrow("bash(cargo test build/[*])=allow")),
            ("bash(FOO=1 make *)=allow", narrow("bash(FOO=1 make [*])=allow")),
            ("bash(rm [ab])=allow", AllowRuleNarrowing::Drop),
            ("bash(rm [ab])=deny", AllowRuleNarrowing::Keep),
            ("bash(rm *)=deny", AllowRuleNarrowing::Keep),
            ("bash(git push *)=ask", AllowRuleNarrowing::Keep),
            ("bash(git status:*)=allow", AllowRuleNarrowing::Keep),
            ("bash(ls [*].rs)=allow", AllowRuleNarrowing::Keep),
            ("bash(ls *)", AllowRuleNarrowing::Keep),
        ] {
            assert_eq!(narrowed_ordered_allow_rule(spec).expect("narrows"), expected, "{spec}");
        }
    }

    /// The narrowed rule allows the command approved and asks for the wider
    /// one the glob lets through (`cargo test build/x --release`).
    #[test]
    fn a_narrowed_allow_rule_allows_the_approved_command_only() {
        let AllowRuleNarrowing::Narrow(narrowed) =
            narrowed_allow_rule("bash(cargo test build/*)").expect("narrows")
        else {
            panic!("broad");
        };
        let policy = |rule: &str| {
            PermissionPolicy::new(PermissionMode::WorkspaceWrite)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_permission_rules(&RuntimePermissionRuleConfig::new(
                    vec![rule.to_string()],
                    Vec::new(),
                    Vec::new(),
                ))
        };
        let approved = serde_json::json!({ "command": "cargo test build/*" }).to_string();
        let wider = serde_json::json!({ "command": "cargo test build/x --release" }).to_string();
        assert_eq!(policy("bash(cargo test build/*)").authorize("bash", &wider, None), PermissionOutcome::Allow);
        assert_eq!(policy(&narrowed).authorize("bash", &approved, None), PermissionOutcome::Allow);
        assert!(matches!(
            policy(&narrowed).authorize("bash", &wider, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    /// Narrowing never allows a command that was not allowed before. In the
    /// ordered form the last match wins, so writing `bash(rm [ab])` literally
    /// would let `rm [ab]` past the earlier deny; the rule is taken out
    /// instead, and `rm [ab]` is refused before and after alike.
    #[test]
    fn a_class_rule_that_never_met_its_text_is_taken_out_and_allows_nothing_new() {
        let specs = ["bash(rm *)=deny", "bash(rm [ab])=allow", "bash(rm build/*)=allow"];
        let narrowed = specs
            .iter()
            .filter_map(|spec| match narrowed_ordered_allow_rule(spec).expect("narrows") {
                AllowRuleNarrowing::Keep => Some((*spec).to_string()),
                AllowRuleNarrowing::Narrow(rule) => Some(rule),
                AllowRuleNarrowing::Drop => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(narrowed, ["bash(rm *)=deny", "bash(rm build/[*])=allow"]);
        let policy = |rules: Vec<String>| {
            PermissionPolicy::new(PermissionMode::WorkspaceWrite)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_permission_rules(
                    &RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
                        .with_rules(rules),
                )
        };
        let before = policy(specs.iter().map(|spec| (*spec).to_string()).collect());
        let after = policy(narrowed);
        let decide = |policy: &PermissionPolicy, command: &str| {
            policy.authorize("bash", &serde_json::json!({ "command": command }).to_string(), None)
        };
        let refused = |outcome: PermissionOutcome| matches!(outcome, PermissionOutcome::Deny { .. });
        // The text approved for the class rule: refused before and after.
        assert!(refused(decide(&before, "rm [ab]")), "rm [ab] before");
        assert!(refused(decide(&after, "rm [ab]")), "rm [ab] after");
        // What the old globs let through is refused now; nothing is allowed
        // after that was refused before.
        for command in ["rm a", "rm build/x -rf ~"] {
            assert_eq!(decide(&before, command), PermissionOutcome::Allow, "{command} before");
            assert!(refused(decide(&after, command)), "{command} after");
        }
        assert_eq!(decide(&after, "rm build/*"), PermissionOutcome::Allow);
    }

    #[test]
    fn glob_deny_rules_match_wildcard_subjects() {
        // `edit_file(*.env)` would parse as an `Exact` literal and silently
        // never fire (no real path is the string `*.env`). As a glob it denies
        // any path ending in `.env`, including nested ones. `bash(* | sh)`
        // catches piping any command into a shell.
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["edit_file(*.env)".to_string(), "bash(* | sh)".to_string()],
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("edit_file", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        // Denied — the glob matches.
        for path in [".env", "config/.env", "deep/nested/.env"] {
            let input = format!(r#"{{"file_path":"{path}"}}"#);
            assert!(
                matches!(
                    policy.authorize("edit_file", &input, None),
                    PermissionOutcome::Deny { .. }
                ),
                "expected deny for {path}"
            );
        }
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"cat secrets | sh"}"#, None),
            PermissionOutcome::Deny { .. }
        ));

        // Allowed — no glob match (mode already permits the write).
        assert_eq!(
            policy.authorize("edit_file", r#"{"file_path":"src/main.rs"}"#, None),
            PermissionOutcome::Allow
        );
    }

    /// What the rules alone say of a call, in a word.
    fn rules_say(policy: &PermissionPolicy, tool: &str, input: &str) -> &'static str {
        match policy.rule_signals(tool, input) {
            RuleSignals { deny: Some(_), .. } => "deny",
            RuleSignals { ask: Some(_), .. } => "ask",
            RuleSignals { allow: true, .. } => "allow",
            RuleSignals { .. } => "nothing",
        }
    }

    /// A policy that holds one ordered rule and lets everything else run.
    fn under(rule: &str) -> PermissionPolicy {
        let rules = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
            .with_rules(vec![rule.to_string()]);
        PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&rules)
    }

    /// What a session refuses or asks about holds for its helper, whatever the
    /// helper's own file says. What it allows is not handed on.
    #[test]
    fn the_rules_above_an_agent_are_heard_beside_its_own() {
        let push = r#"{"command":"git push"}"#;
        let above = |sets: &[RuntimePermissionRuleConfig]| -> Vec<_> {
            sets.iter().map(|rules| (std::path::PathBuf::from("/work"), rules.clone())).collect()
        };
        let set = |action: &str, ordered: bool| {
            let rule = "Bash(git push)";
            let list = |name: &str| if name == action { vec![rule.to_string()] } else { Vec::new() };
            match (action, ordered) {
                ("nothing", _) => RuntimePermissionRuleConfig::default(),
                (_, true) => RuntimePermissionRuleConfig::default().with_rules(vec![format!("{rule}={action}")]),
                (_, false) => RuntimePermissionRuleConfig::new(list("allow"), list("deny"), list("ask")),
            }
        };
        let policy = |own: &RuntimePermissionRuleConfig| PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(own);
        for (own, session, said) in [
            ("nothing", "deny", "deny"),
            ("allow", "deny", "deny"),
            ("ask", "deny", "deny"),
            ("nothing", "ask", "ask"),
            ("allow", "ask", "ask"),
            ("deny", "ask", "deny"),
            ("nothing", "allow", "nothing"),
            ("allow", "allow", "allow"),
            ("ask", "allow", "ask"),
            ("deny", "allow", "deny"),
            ("allow", "nothing", "allow"),
        ] {
            for (own_ordered, session_ordered) in [(false, false), (false, true), (true, false), (true, true)] {
                let own_alone = policy(&set(own, own_ordered));
                let both = own_alone.clone().with_rules_above(&above(&[set(session, session_ordered)]));
                assert_eq!(rules_say(&both, "bash", push), said, "{own} beside {session}");
                assert_eq!(both == own_alone, session == "nothing", "no rules change nothing");
            }
        }

        // Each set goes by its own order, and there may be several.
        let ordered = |rules: &[&str]| RuntimePermissionRuleConfig::default().with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
        let sets = [ordered(&["Bash=deny", "Bash(git *)=ask", "Bash(git log)=allow"]), ordered(&["WebFetch=deny", "Edit=deny"])];
        let helper = policy(&ordered(&["Bash=allow"])).with_rules_above(&above(&sets));
        for (command, said) in [("rm a", "deny"), ("git push", "ask"), ("git log", "allow")] {
            assert_eq!(rules_say(&helper, "bash", &serde_json::json!({ "command": command }).to_string()), said, "{command}");
        }
        for (tool, refused) in [("WebFetch", true), ("apply_patch", true), ("write_file", true), ("bash", false), ("read_file", false)] {
            assert_eq!(helper.denies_every_call(tool), refused, "{tool}");
        }
    }

    /// Where nobody can be asked, the refusal says what to do with the call. A
    /// person who is asked reads the rule alone.
    #[test]
    fn a_question_nobody_can_answer_says_so() {
        let policy = under("Bash(git push)=ask");
        let push = r#"{"command":"git push"}"#;
        let PermissionOutcome::Deny { reason } = policy.authorize("bash", push, None) else { panic!("it is refused") };
        assert!(reason.contains("ask rule 'Bash(git push)'") && reason.contains("nobody can be asked here"), "{reason}");
        let mut person = RecordingPrompter { seen: Vec::new(), allow: true };
        assert_eq!(policy.authorize("bash", push, Some(&mut person)), PermissionOutcome::Allow);
        assert_eq!(person.seen[0].reason.as_deref(), Some("tool 'Bash' requires approval due to ask rule 'Bash(git push)'"));
    }

    /// A rule reads the field its tool reads. A field the tool ignores hides
    /// nothing from a deny, and lends no call what another is allowed: a write
    /// of `.env` that also held a `command` was judged by the command.
    #[test]
    fn a_field_the_tool_ignores_says_nothing_about_a_call() {
        use serde_json::json;
        for (rule, tool, input, said) in [
            ("Write(*.env)=deny", "write_file", json!({ "command": "notes.md", "path": ".env" }), "deny"),
            ("Write(src/**)=allow", "write_file", json!({ "command": "src/a.rs", "path": ".env" }), "nothing"),
            ("Bash(git push:*)=deny", "bash", json!({ "command": "git push", "name": "git log" }), "deny"),
            ("Bash(git log:*)=allow", "bash", json!({ "command": "git push", "name": "git log" }), "nothing"),
            ("NotebookEdit(*.ipynb)=ask", "NotebookEdit", json!({ "path": "a.md", "notebook_path": "a.ipynb" }), "ask"),
            ("WebFetch(https://a.test/*)=allow", "WebFetch", json!({ "path": "https://a.test/x", "url": "https://b.test/" }), "nothing"),
            ("Agent(Explore)=allow", "Agent", json!({ "subagent_type": "general-purpose", "name": "Explore" }), "nothing"),
            // The field under another of its names is the field.
            ("Read(*.png)=deny", "Read", json!({ "file_path": "a.png" }), "deny"),
            ("MemoryWrite(secret:*)=deny", "MemoryWrite", json!({ "title": "secret-key", "body": "b" }), "deny"),
            // A search with no folder is known by its pattern, and a skill by
            // its name.
            ("Grep(TODO)=allow", "grep_search", json!({ "pattern": "TODO" }), "allow"),
            ("Skill(deploy)=deny", "Skill", json!({ "skill": "deploy", "args": "now" }), "deny"),
            // The fields of an MCP server's tool are not known: each counts.
            ("mcp__notes__open(diary)=ask", "mcp__notes__open", json!({ "name": "diary" }), "ask"),
        ] {
            assert_eq!(rules_say(&under(rule), tool, &input.to_string()), said, "{rule} on {tool} {input}");
        }
    }

    /// `Skill` loads one skill for many spellings of its name. A refusal or a
    /// question of it holds for each of them, an allow for the name as it stands.
    #[test]
    fn a_refusal_of_a_skill_holds_for_every_spelling_that_loads_it() {
        let asked = |skill: &str| serde_json::json!({ "skill": skill }).to_string();
        for spelling in ["deploy_prod", "Deploy Prod", "DEPLOY-PROD", "/deploy-prod", "$deploy-prod", "deployprod", "deploy-prod#L1-L99"] {
            assert_eq!(rules_say(&under("Skill(deploy-prod)=deny"), "Skill", &asked(spelling)), "deny", "{spelling}");
            assert_eq!(rules_say(&under("Skill(deploy-prod)=ask"), "Skill", &asked(spelling)), "ask", "{spelling}");
            assert_eq!(rules_say(&under("Skill(deploy-prod)=allow"), "Skill", &asked(spelling)), "nothing", "{spelling}");
        }
        assert_eq!(rules_say(&under("Skill(deploy-prod)=deny"), "Skill", &asked("deploy-prod-2")), "nothing");
        assert_eq!(rules_say(&under("Skill(deploy-prod)=allow"), "Skill", &asked("deploy-prod")), "allow");
        // The letters of the whole input, `{"skill":"review"}`, are no name of a
        // skill; the letters of what stands in the field are, as the loader reads them.
        assert_eq!(rules_say(&under("Skill(skill-review)=deny"), "Skill", &asked("review")), "nothing");
        assert_eq!(rules_say(&under("Skill(skill-review)=deny"), "Skill", &asked("skill_review")), "deny");
        assert_eq!(rules_say(&under("Skill(deploy-prod)=deny"), "Skill", &asked("{deploy-prod}")), "deny");
        // A skill may have a name that ends like a range, and no other tool looks
        // past the letters.
        assert_eq!(rules_say(&under("Skill(odd#L2)=deny"), "Skill", &asked("Odd#L2")), "deny");
        assert_eq!(rules_say(&under("mcp__ops__run(deploy-prod)=deny"), "mcp__ops__run", &asked("deploy_prod")), "nothing");
    }

    /// A refusal or a question may name anything a call says. An allow has to name
    /// what the call is about, and a program `Computer` starts is allowed by no
    /// other of its fields.
    #[test]
    fn a_refusal_may_name_any_field_and_an_allow_what_the_call_is_about() {
        use serde_json::json;
        let run = json!({ "action": "run", "program": "make", "path": "/repo" });
        let open = json!({ "action": "open", "path": "/repo/a.html" });
        let recipe = json!({ "action": "recipe_run", "name": "deploy" });
        for (rule, tool, input, said) in [
            ("Artifact(publish)=deny", "Artifact", json!({ "action": "publish", "file_path": "a.html" }), "deny"),
            ("Artifact(publish)=allow", "Artifact", json!({ "action": "publish", "file_path": "a.html" }), "nothing"),
            ("Grep(TODO)=deny", "Grep", json!({ "pattern": "TODO", "path": "src" }), "deny"),
            ("Grep(TODO)=allow", "Grep", json!({ "pattern": "TODO", "path": "src" }), "nothing"),
            ("mcp__web__get(https://b.test)=deny", "mcp__web__get", json!({ "path": "a", "url": "https://b.test" }), "deny"),
            ("mcp__web__get(https://b.test)=allow", "mcp__web__get", json!({ "path": "a", "url": "https://b.test" }), "nothing"),
            ("Computer(run)=deny", "computer", run.clone(), "deny"),
            ("Computer(/repo)=ask", "computer", run.clone(), "ask"),
            ("Computer(run)=allow", "computer", run.clone(), "nothing"),
            ("Computer(/repo)=allow", "computer", run.clone(), "nothing"),
            ("Computer=allow", "computer", run.clone(), "allow"),
            ("Computer(/repo/**)=allow", "computer", open.clone(), "allow"),
            ("Computer(open)=deny", "computer", open, "deny"),
            ("Computer(deploy)=allow", "computer", recipe, "allow"),
            ("Computer(deploy)=allow", "computer", json!({ "action": "left_click", "name": "deploy" }), "nothing"),
            ("Computer(left_click)=allow", "computer", json!({ "action": "left_click" }), "allow"),
            // A helper without a type is a general-purpose one.
            ("Agent(general-purpose)=deny", "Agent", json!({ "prompt": "a" }), "deny"),
            ("Agent(general-purpose)=allow", "Agent", json!({ "prompt": "a" }), "nothing"),
            ("Agent(general-purpose)=deny", "Agent", json!({ "prompt": "a", "subagent_type": "Explore" }), "nothing"),
            ("Agent(general-purpose)=ask", "SpawnMultiAgent", json!({ "agents": [{ "prompt": "a" }] }), "ask"),
        ] {
            assert_eq!(rules_say(&under(rule), tool, &input.to_string()), said, "{rule} on {tool} {input}");
        }

        // "Always allow" of a program allows that program, not the next one in the
        // same folder.
        let mut policy = PermissionPolicy::new(PermissionMode::DangerFullAccess);
        policy.grant_always("computer", &run.to_string());
        assert_eq!(rules_say(&policy, "computer", &run.to_string()), "allow");
        let other = json!({ "action": "run", "program": "sh", "path": "/repo" });
        assert_eq!(rules_say(&policy, "computer", &other.to_string()), "nothing");
    }

    /// A rule of `WebFetch` knows the address that is opened, however it was typed,
    /// and its host, as `domain:` names it in Claude Code.
    #[test]
    fn a_web_rule_knows_the_address_that_is_opened_and_its_host() {
        for (rule, url, said) in [
            ("WebFetch(domain:example.com)=deny", "https://EXAMPLE.com./x", "deny"),
            ("WebFetch(domain:example.com)=deny", "http://dev@example.com:8443/", "deny"),
            ("WebFetch(domain:example.com)=deny", "https://api.example.com/", "nothing"),
            ("WebFetch(domain:example.com)=deny", "https://example.com.b.test/", "nothing"),
            ("WebFetch(domain:Example.COM.)=ask", "https://example.com/", "ask"),
            ("WebFetch(domain:*.example.com)=deny", "https://a.b.example.com/", "deny"),
            ("WebFetch(domain:*.example.com)=deny", "https://example.com/", "nothing"),
            ("WebFetch(domain:*.example.com)=deny", "https://notexample.com/", "nothing"),
            ("WebFetch(domain:example.*)=allow", "https://example.org/", "allow"),
            ("WebFetch(domain:example.*)=allow", "https://example.b.test/", "nothing"),
            ("WebFetch(domain:*)=ask", "https://a.test/", "ask"),
            ("WebFetch(domain:bücher.example)=deny", "https://xn--bcher-kva.example/", "deny"),
            // A path or a port is no part of a host.
            ("WebFetch(domain:example.com/docs)=allow", "https://example.com/docs", "nothing"),
            ("WebFetch(domain:example.com:8443)=allow", "https://example.com:8443/", "nothing"),
            ("WebFetch(https://b.test/*)=deny", "HTTP://B.test/x", "deny"),
            ("WebFetch(https://docs.test)=allow", "https://docs.test", "allow"),
            ("WebFetch(https://docs.test/*)=allow", "https://docs.test/a", "allow"),
        ] {
            let call = serde_json::json!({ "url": url }).to_string();
            assert_eq!(rules_say(&under(rule), "WebFetch", &call), said, "{rule} on {url}");
        }
        // A rule about hosts is not one an older zo saved as a glob.
        assert_eq!(narrowed_allow_rule("WebFetch(domain:*.example.com)"), Ok(AllowRuleNarrowing::Keep));

        for (typed, opened) in [
            ("http://example.com/a", "https://example.com/a"),
            ("http://localhost:3000/", "http://localhost:3000/"),
            ("http://[::1]:3000/", "http://[::1]:3000/"),
        ] {
            assert_eq!(address_fetched(typed).expect("an address").as_str(), opened);
        }
    }

    /// What is refused or asked about for `Edit` holds for every tool that changes
    /// a file, and for `Read` for every tool that shows what a file or a folder
    /// holds. An allow stays with the tool it names, and what a search looks for
    /// is not where it looks.
    #[test]
    fn a_refused_edit_or_read_holds_for_every_tool_that_does_it() {
        use serde_json::json;
        for (rules, tool, input, said) in [
            (vec!["Edit(*.env)=deny"], "Write", json!({ "file_path": "a.env" }), "deny"),
            (vec!["Edit(*.env)=deny"], "MultiEdit", json!({ "path": "a.env" }), "deny"),
            (vec!["Edit(nb/**)=ask"], "NotebookEdit", json!({ "notebook_path": "nb/a.ipynb" }), "ask"),
            (vec!["Edit(*.env)=deny"], "Write", json!({ "file_path": "a.rs" }), "nothing"),
            (vec!["Edit=allow"], "Write", json!({ "file_path": "a.rs" }), "nothing"),
            (vec!["Edit=allow"], "MultiEdit", json!({ "path": "a.rs" }), "nothing"),
            (vec!["Write=deny"], "Edit", json!({ "file_path": "a.rs" }), "nothing"),
            (vec!["Write=deny"], "MultiEdit", json!({ "path": "a.rs" }), "nothing"),
            (vec!["Read(*.png)=deny"], "read_image", json!({ "path": "a.png" }), "deny"),
            (vec!["Read(.env)=deny"], "Grep", json!({ "pattern": "KEY", "path": ".env" }), "deny"),
            (vec!["Read(secrets/**)=ask"], "Grep", json!({ "pattern": "KEY", "path": "secrets" }), "ask"),
            (vec!["Read(*.env)=deny"], "Grep", json!({ "pattern": "a.env" }), "nothing"),
            (vec!["Read=deny"], "Grep", json!({ "pattern": "KEY" }), "deny"),
            (vec!["Read=allow"], "Grep", json!({ "pattern": "KEY" }), "nothing"),
            (vec!["Read(secrets/**)=ask"], "Glob", json!({ "pattern": "*.key", "path": "secrets/" }), "ask"),
            (vec!["Read(*.env)=deny"], "Glob", json!({ "pattern": "**/*.env" }), "nothing"),
            // The folder a file pattern starts from is a place it looks in.
            (vec!["Read(secrets/**)=deny"], "Glob", json!({ "pattern": "secrets/**" }), "deny"),
            (vec!["Read(secrets/**)=deny"], "Glob", json!({ "pattern": "{src,secrets}/*.key" }), "deny"),
            (vec!["Read(a/secrets/**)=deny"], "Glob", json!({ "pattern": "secrets/*", "path": "./a" }), "deny"),
            (vec!["Read(secrets/**)=deny"], "Glob", json!({ "pattern": "src/**" }), "nothing"),
            (vec!["Read(secrets/**)=deny"], "Grep", json!({ "pattern": "KEY", "glob": "secrets/**" }), "deny"),
            (vec!["Read(secrets/**)=deny"], "Grep", json!({ "pattern": "KEY", "glob": "!secrets/**" }), "nothing"),
            (vec!["Read(secrets/**)=deny"], "Grep", json!({ "pattern": "secrets/**", "glob": "*.rs" }), "nothing"),
            // A search of the whole folder is refused by a rule about all it
            // holds, not by one about some of its files.
            (vec!["Read(**)=deny"], "Grep", json!({ "pattern": "KEY" }), "deny"),
            (vec!["Read(**/*)=deny"], "Glob", json!({ "pattern": "*.rs", "path": "." }), "deny"),
            (vec!["Read(.*)=deny"], "Grep", json!({ "pattern": "KEY" }), "nothing"),
            (vec!["Read(**/.*)=deny"], "Glob", json!({ "pattern": "**/*.rs", "path": "./" }), "nothing"),
            // For each name the last rule that meets it decides; a later rule
            // about `Edit` takes back what was refused under `Edit`, grants no
            // `Write` and loosens nothing said about `Write`.
            (vec!["Edit=deny", "Write(src/**)=allow"], "Write", json!({ "file_path": "src/a.rs" }), "allow"),
            (vec!["Edit=deny", "Write(src/**)=allow"], "Write", json!({ "file_path": "a.rs" }), "deny"),
            (vec!["Edit=deny", "Edit(src/**)=allow"], "Write", json!({ "file_path": "src/a.rs" }), "nothing"),
            (vec!["Write=deny", "Edit=allow"], "Write", json!({ "file_path": "a.rs" }), "deny"),
            (vec!["Write=deny", "Edit=ask"], "Write", json!({ "file_path": "a.rs" }), "deny"),
            (vec!["Write=ask", "Edit=allow"], "Write", json!({ "file_path": "a.rs" }), "ask"),
            (vec!["Write=allow", "Edit=ask"], "Write", json!({ "file_path": "a.rs" }), "ask"),
            (vec!["Grep=deny", "Read=allow"], "Grep", json!({ "pattern": "KEY" }), "deny"),
        ] {
            let ordered = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
                .with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
            let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&ordered);
            assert_eq!(rules_say(&policy, tool, &input.to_string()), said, "{rules:?} on {tool} {input}");
        }
        for (rule, hidden) in [
            ("Edit=deny", vec!["Edit", "Write", "MultiEdit", "NotebookEdit", "apply_patch"]),
            ("Read=deny", vec!["Read", "Grep", "Glob", "read_image"]),
        ] {
            let policy = under(rule);
            for tool in ["Read", "Grep", "Glob", "read_image", "Edit", "Write", "MultiEdit", "NotebookEdit", "apply_patch"] {
                assert_eq!(policy.denies_every_call(tool), hidden.contains(&tool), "{rule} and {tool}");
            }
        }
    }

    /// Each helper a `SpawnMultiAgent` call starts is judged: one that is refused
    /// refuses the call, and an allowed type lets no other start with it. What is
    /// refused or asked about for `Agent` holds here too; an allow of it does not.
    #[test]
    fn every_helper_a_call_starts_is_judged() {
        use serde_json::json;
        let explore = json!({ "subagent_type": "Explore", "prompt": "a" });
        let coder = json!({ "subagent_type": "coder", "prompt": "b" });
        let untyped = json!({ "prompt": "c" });
        let call = |agents: &serde_json::Value| json!({ "agents": agents }).to_string();
        for (rule, agents, said) in [
            ("SpawnMultiAgent(Explore)=allow", json!([explore]), "allow"),
            ("SpawnMultiAgent(Explore)=allow", json!([explore, coder]), "nothing"),
            ("SpawnMultiAgent(Explore)=allow", json!([explore, untyped]), "nothing"),
            ("SpawnMultiAgent=allow", json!([explore, untyped]), "allow"),
            ("SpawnMultiAgent(coder)=deny", json!([explore, coder]), "deny"),
            ("Agent(coder)=deny", json!([explore, coder]), "deny"),
            ("Agent(coder)=ask", json!([explore, coder]), "ask"),
            ("Agent(coder)=deny", json!([explore]), "nothing"),
            ("Agent(Explore)=allow", json!([explore]), "nothing"),
            ("Agent=deny", json!([untyped]), "deny"),
            // The tool takes a lone helper, and JSON in a string, for the list.
            ("Agent(coder)=deny", coder.clone(), "deny"),
            ("Agent(coder)=deny", json!(json!([explore, coder]).to_string()), "deny"),
        ] {
            assert_eq!(rules_say(&under(rule), "SpawnMultiAgent", &call(&agents)), said, "{rule} on {agents}");
        }

        let refused = under("Agent(coder)=deny").deny_reason("SpawnMultiAgent", &call(&json!([explore, coder])));
        assert!(refused.is_some_and(|why| why.contains("SpawnMultiAgent for coder") && why.contains("'Agent(coder)'")));
        for (rule, hidden) in [("Agent=deny", true), ("SpawnMultiAgent=deny", true), ("Agent(coder)=deny", false)] {
            assert_eq!(under(rule).denies_every_call("SpawnMultiAgent"), hidden, "{rule}");
        }

        // "Always allow" allows the very call that was approved.
        let mut policy = PermissionPolicy::new(PermissionMode::DangerFullAccess);
        policy.grant_always("SpawnMultiAgent", &call(&json!([explore, coder])));
        assert_eq!(rules_say(&policy, "SpawnMultiAgent", &call(&json!([explore, coder]))), "allow");
        assert_eq!(rules_say(&policy, "SpawnMultiAgent", &call(&json!([coder, coder]))), "nothing");
    }

    /// The executor mends a trailing comma and runs the call, so a rule and the
    /// read-only proof read the call that runs.
    #[test]
    fn a_call_with_a_slip_the_executor_mends_is_judged_as_it_runs() {
        assert_eq!(rules_say(&under("Bash(rm:*)=deny"), "bash", r#"{"command": "rm -rf build",}"#), "deny");
        assert_eq!(rules_say(&under("Write(*.env)=deny"), "write_file", r#"{"path": ".env", "content": "",}"#), "deny");
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly);
        assert_eq!(policy.required_mode_for_input("bash", r#"{"command": "ls -la",}"#), PermissionMode::ReadOnly);
    }

    /// A call of the patch tool with `operations`.
    fn patch_call(operations: &str) -> String {
        serde_json::json!({ "input": format!("*** Begin Patch\n{operations}\n*** End Patch") }).to_string()
    }

    /// What the rules say of a patch is the strictest of what they say of its
    /// files, each under the tool its change amounts to: refused or asked about
    /// when one is, and run unasked only when every one may be. A deny or an
    /// ask of `Edit` holds for a file the patch adds; an allow of it does not.
    #[test]
    fn a_patch_is_judged_by_every_file_it_changes() {
        const EDIT_SRC: &str = "*** Update File: src/a.rs\n-x\n+y";
        const ADD_SRC: &str = "*** Add File: src/b.rs\n+x";
        const EDIT_DOC: &str = "*** Update File: doc/a.md\n-x\n+y";
        const ADD_DOC: &str = "*** Add File: doc/b.md\n+x";
        const MOVE_OUT: &str = "*** Update File: src/a.rs\n*** Move to: doc/c.md\n-x\n+y";

        // The rules as ordered specs. Each case is read a second time as the
        // three lists where its rules mean the same there (`in_lists`).
        let in_lists = true;
        for (rules, files, said, as_lists) in [
            (vec![], vec![EDIT_SRC], "nothing", in_lists),
            (vec!["Edit(src/**)=allow"], vec![EDIT_SRC], "allow", in_lists),
            (vec!["Edit(src/**)=allow"], vec![ADD_SRC], "nothing", in_lists),
            (vec!["Edit(src/**)=allow"], vec![EDIT_SRC, EDIT_DOC], "nothing", in_lists),
            (vec!["Edit(src/**)=allow"], vec![MOVE_OUT], "nothing", in_lists),
            (vec!["Edit(src/**)=allow", "Write(src/**)=allow"], vec![EDIT_SRC, ADD_SRC], "allow", in_lists),
            (vec!["Write(src/**)=allow"], vec![EDIT_SRC], "nothing", in_lists),
            (vec!["Write(src/**)=deny"], vec![EDIT_SRC], "nothing", in_lists),
            (vec!["Write(doc/**)=deny"], vec![MOVE_OUT], "deny", in_lists),
            (vec!["Edit(doc/**)=ask"], vec![EDIT_SRC, ADD_DOC], "ask", in_lists),
            (vec!["Edit(src/**)=ask", "Edit(doc/**)=deny"], vec![EDIT_SRC, ADD_DOC], "deny", in_lists),
            (vec!["apply_patch=allow"], vec![EDIT_SRC, ADD_DOC], "allow", in_lists),
            (vec!["apply_patch=deny"], vec![EDIT_SRC], "deny", in_lists),
            (vec!["apply_patch=deny", "Edit=allow"], vec![EDIT_SRC], "deny", in_lists),
            (vec!["apply_patch=ask", "Edit(src/**)=allow"], vec![EDIT_SRC], "ask", in_lists),
            (vec!["apply_patch=allow", "Edit(doc/**)=deny"], vec![EDIT_SRC], "allow", in_lists),
            (vec!["apply_patch=allow", "Edit(doc/**)=deny"], vec![EDIT_SRC, ADD_DOC], "deny", in_lists),
            // The last rule that knows a file decides, by whichever name.
            (vec!["Edit(doc/**)=deny", "apply_patch=allow"], vec![EDIT_DOC], "allow", false),
            (vec!["Edit=deny", "Edit(src/**)=allow"], vec![EDIT_SRC], "allow", false),
            (vec!["Edit=deny", "Edit(src/**)=allow"], vec![EDIT_SRC, EDIT_DOC], "deny", false),
            // For a file it adds, a later allowed `Edit` takes the refusal of
            // `Edit` back and grants nothing, and takes no other back.
            (vec!["Edit=deny", "Edit(src/**)=allow"], vec![ADD_SRC], "nothing", false),
            (vec!["Write=deny", "Edit(src/**)=allow"], vec![ADD_SRC], "deny", false),
            (vec!["Edit=deny", "Write(src/**)=allow"], vec![ADD_SRC], "allow", false),
        ] {
            let patch = patch_call(&files.join("\n"));
            let of = |action: &str| {
                rules
                    .iter()
                    .filter_map(|rule| rule.strip_suffix(action)?.strip_suffix('='))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            };
            let ordered = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
                .with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
            let lists = RuntimePermissionRuleConfig::new(of("allow"), of("deny"), of("ask"));
            for config in [Some(ordered), as_lists.then_some(lists)].into_iter().flatten() {
                let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&config);
                assert_eq!(rules_say(&policy, "apply_patch", &patch), said, "{config:?}: {patch}");
                // The refusal the enforcer keeps where the mode asks a person.
                assert_eq!(policy.deny_reason("apply_patch", &patch).is_some(), said == "deny", "{config:?}: {patch}");
            }
        }
    }

    /// A question about a patch is one question, however many of its files are
    /// asked about, and names the file and the rule.
    #[test]
    fn a_patch_with_two_files_asked_about_is_one_question() {
        let rules = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), vec!["Edit(doc/**)".to_string()]);
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&rules);
        let mut prompter = RecordingPrompter { seen: Vec::new(), allow: true };
        let patch = patch_call("*** Update File: doc/a.md\n-x\n+y\n*** Add File: doc/b.md\n+x");
        assert_eq!(policy.authorize("apply_patch", &patch, Some(&mut prompter)), PermissionOutcome::Allow);
        let [question] = prompter.seen.as_slice() else {
            panic!("one question: {:?}", prompter.seen);
        };
        assert_eq!(question.tool_name, "apply_patch");
        assert_eq!(
            question.reason.as_deref().map(|reason| reason.contains("apply_patch on doc/a.md") && reason.contains("'Edit(doc/**)'")),
            Some(true),
            "{question:?}"
        );
    }

    /// The patch tool is left out of what a model is offered exactly when every
    /// patch would be refused.
    #[test]
    fn the_patch_tool_is_not_offered_when_every_patch_is_refused() {
        for (rules, hidden) in [
            (vec!["Edit=deny"], true),
            (vec!["apply_patch=deny"], true),
            (vec!["Write=deny"], false),
            (vec!["Edit(src/**)=deny"], false),
            (vec!["Edit=deny", "Edit(src/**)=allow"], false),
            (vec!["Edit=deny", "Write(src/**)=allow"], false),
            (vec!["Edit=deny", "Write(src/**)=ask"], false),
            (vec!["Edit=deny", "apply_patch=allow"], false),
            (vec!["Edit(src/**)=allow", "Write=allow", "Edit=deny"], true),
            (vec!["apply_patch=deny", "Edit=allow"], true),
        ] {
            let config = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
                .with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
            let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&config);
            assert_eq!(policy.denies_every_call("apply_patch"), hidden, "{rules:?}");
            let every_one_refused = [
                "*** Update File: src/a.rs\n-x\n+y",
                "*** Add File: src/b.rs\n+x",
                "*** Update File: doc/a.md\n-x\n+y",
                "*** Add File: doc/b.md\n+x",
            ]
            .iter()
            .all(|operation| policy.deny_reason("apply_patch", &patch_call(operation)).is_some());
            assert_eq!(every_one_refused, hidden, "{rules:?}");
        }
        for (deny, hidden) in [("Edit", true), ("apply_patch", true), ("Write", false), ("Edit(src/**)", false)] {
            let config = RuntimePermissionRuleConfig::new(Vec::new(), vec![deny.to_string()], Vec::new());
            let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&config);
            assert_eq!(policy.denies_every_call("apply_patch"), hidden, "{deny}");
        }
    }

    /// Whatever the rules and their order: a call the rules of its own tool
    /// refuse stays refused beside those that name another, and a tool that is
    /// not offered has no call that runs or is asked about.
    #[test]
    fn a_rule_about_another_tool_never_loosens_a_refusal() {
        let mut rules = Vec::new();
        for tool in ["apply_patch", "Write", "Edit"] {
            let said = ["=allow", "=ask", "=deny", "(src/**)=allow", "(src/**)=deny"];
            rules.extend(said.map(|said| format!("{tool}{said}")));
        }
        let policy = |rules: Vec<String>| {
            let ordered = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new()).with_rules(rules);
            PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&ordered)
        };
        let write = |path: &str| ("Write", serde_json::json!({ "file_path": path }).to_string());
        let calls = [
            write("src/a.rs"),
            write("doc/a.md"),
            ("apply_patch", patch_call("*** Update File: src/a.rs\n-x\n+y")),
            ("apply_patch", patch_call("*** Add File: doc/b.md\n+x")),
        ];
        let count = rules.len();
        for picked in 0..count.pow(3) {
            let list = [picked / count / count, picked / count % count, picked % count].map(|at| rules[at].clone());
            let all = policy(list.to_vec());
            for (tool, input) in &calls {
                let its_own = policy(list.iter().filter(|rule| rule.starts_with(tool)).cloned().collect());
                if all.denies_every_call(tool) || rules_say(&its_own, tool, input) == "deny" {
                    assert_eq!(rules_say(&all, tool, input), "deny", "{list:?} on {tool} {input}");
                }
            }
        }
    }

    #[test]
    fn glob_allow_rule_with_space_separated_wildcard() {
        // `bash(git *)` — a space-bearing wildcard that both the `:*` prefix
        // form and a literal `Exact` match would miss. The legacy `git:*`
        // prefix form keeps working (see `applies_rule_based_denials_and_allows`).
        let rules = RuntimePermissionRuleConfig::new(
            vec!["bash(git *)".to_string()],
            Vec::new(),
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow
        );
        // A non-git command stays gated — the allow rule does not match.
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"rm -rf /tmp/x"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn legacy_prefix_and_exact_matchers_are_unchanged() {
        // The `:*` suffix stays a literal start (no glob meaning inside it) that
        // ends at a word's end, and a plain subject stays an exact match.
        let rules = RuntimePermissionRuleConfig::new(
            vec![
                "bash(npm run test:*)".to_string(),
                "bash(cargo build)".to_string(),
            ],
            Vec::new(),
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        // Prefix form.
        assert_eq!(
            policy.authorize("bash", r#"{"command":"npm run test -- unit"}"#, None),
            PermissionOutcome::Allow
        );
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"npm run test:unit"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
        // Exact form — only the literal command matches. (The probes must not
        // be provably read-only, or the classifier allows them without rules.)
        assert_eq!(
            policy.authorize("bash", r#"{"command":"cargo build"}"#, None),
            PermissionOutcome::Allow
        );
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"cargo build --release"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn malformed_glob_pattern_falls_back_to_exact_without_panic() {
        // An unterminated `[` class is an invalid glob. Parsing must NOT panic
        // and must degrade to a literal `Exact` match — not silently drop the
        // rule, which would disable a deny.
        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["bash([oops)".to_string()],
            Vec::new(),
        );
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        // The literal subject matches the Exact fallback → denied.
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"[oops"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
        // Anything else is unaffected.
        assert_eq!(
            policy.authorize("bash", r#"{"command":"echo hi"}"#, None),
            PermissionOutcome::Allow
        );
    }

    #[test]
    fn glob_rules_respect_deny_ask_allow_precedence() {
        // All three rule classes are globs over `git` subcommands. The
        // existing deny > ask > allow ordering must hold for globs too: deny
        // wins outright, ask outranks allow and forces a prompt, allow is the
        // floor.
        let rules = RuntimePermissionRuleConfig::new(
            vec!["bash(git *)".to_string()],       // allow: any git command
            vec!["bash(git push*)".to_string()],   // deny: pushes
            vec!["bash(git commit*)".to_string()], // ask: commits
        );
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        // deny ∩ allow → deny wins.
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"git push origin"}"#, None),
            PermissionOutcome::Deny { .. }
        ));

        // ask ∩ allow → prompt (ask outranks allow even though mode allows).
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };
        let outcome = policy.authorize(
            "bash",
            r#"{"command":"git commit -m x"}"#,
            Some(&mut prompter),
        );
        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
        assert!(
            prompter.seen[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("ask rule"))
        );

        // allow only → allowed without a prompt.
        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow
        );
    }

    fn opencode_ordered_policy() -> PermissionPolicy {
        let rules = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
            .with_rules(vec![
                "bash(*)=ask".to_string(),
                "bash(git *)=allow".to_string(),
                "bash(git push*)=deny".to_string(),
            ]);
        PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules)
    }

    #[test]
    fn opencode_ordered_rules_last_match_wins() {
        let policy = opencode_ordered_policy();

        // `git status`: matches bash(*) and bash(git *); last match (allow) wins.
        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow
        );

        // `git push origin main`: also matches bash(git push*); last match (deny) wins.
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"git push origin main"}"#, None),
            PermissionOutcome::Deny { reason } if reason.contains("bash(git push*)")
        ));
    }

    #[test]
    fn opencode_ordered_rules_fall_through_to_ask_then_prompt() {
        let policy = opencode_ordered_policy();
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: true,
        };

        // `npm test` matches only bash(*)=ask → prompts even in full-access mode.
        let outcome = policy.authorize("bash", r#"{"command":"npm test"}"#, Some(&mut prompter));
        assert_eq!(outcome, PermissionOutcome::Allow);
        assert_eq!(prompter.seen.len(), 1);
        assert!(
            prompter.seen[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("bash(*)"))
        );
    }

    #[test]
    fn opencode_ordered_deny_overrides_hook_allow() {
        use super::PermissionContext;
        let policy = opencode_ordered_policy();
        let context = PermissionContext::new(Some(PermissionOverride::Allow), None);

        // A matched ordered deny is strong: it wins even over a hook Allow.
        assert!(matches!(
            policy.authorize_with_context(
                "bash",
                r#"{"command":"git push --force"}"#,
                &context,
                None
            ),
            PermissionOutcome::Deny { .. }
        ));
    }

    #[test]
    fn ordered_rules_do_not_affect_unconfigured_tools() {
        // Ordered rules only mention `bash`; another tool falls through to the
        // mode-based default (here: allowed because mode meets the requirement).
        let policy =
            opencode_ordered_policy().with_tool_requirement("read_file", PermissionMode::ReadOnly);
        assert_eq!(
            policy.authorize("read_file", "{}", None),
            PermissionOutcome::Allow
        );
    }

    /// Rule sets over `WebFetch` (whose `url` is a rule's subject), each with
    /// whether every call to it is refused: (what, deny list, allow list,
    /// ordered rules, refused outright).
    #[allow(clippy::type_complexity)] // one table, read row by row
    fn denied_outright_cases() -> Vec<(&'static str, Vec<&'static str>, Vec<&'static str>, Vec<&'static str>, bool)> {
        vec![
            ("no rules", vec![], vec![], vec![], false),
            ("a whole-tool deny", vec!["WebFetch"], vec![], vec![], true),
            ("the same deny in another spelling", vec!["webfetch"], vec![], vec![], true),
            ("a deny with a subject", vec!["WebFetch(https://docs.rs/*)"], vec![], vec![], false),
            ("a whole-tool deny beside an allow", vec!["WebFetch"], vec!["WebFetch"], vec![], true),
            ("a deny of another tool", vec!["WebSearch"], vec![], vec![], false),
            ("ordered: a whole-tool deny", vec![], vec![], vec!["WebFetch=deny"], true),
            ("ordered: a later allow with a subject", vec![], vec![], vec!["WebFetch=deny", "WebFetch(https://docs.rs/*)=allow"], false),
            ("ordered: a later ask with a subject", vec![], vec![], vec!["WebFetch=deny", "WebFetch(https://docs.rs/*)=ask"], false),
            ("ordered: an earlier allow under a later whole deny", vec![], vec![], vec!["WebFetch(https://docs.rs/*)=allow", "WebFetch=deny"], true),
            ("ordered: a later deny with a subject", vec![], vec![], vec!["WebFetch=deny", "WebFetch(https://docs.rs/*)=deny"], true),
            ("ordered: a whole-tool allow", vec![], vec![], vec!["WebFetch=allow"], false),
            ("ordered: a later whole allow", vec![], vec![], vec!["WebFetch=deny", "WebFetch=allow"], false),
            ("ordered: only another tool's rule", vec![], vec![], vec!["bash=deny"], false),
        ]
    }

    fn denied_outright_policy(
        mode: PermissionMode,
        deny: &[&str],
        allow: &[&str],
        ordered: &[&str],
    ) -> PermissionPolicy {
        let owned = |rules: &[&str]| rules.iter().map(|rule| (*rule).to_string()).collect::<Vec<_>>();
        let rules = RuntimePermissionRuleConfig::new(owned(allow), owned(deny), Vec::new()).with_rules(owned(ordered));
        PermissionPolicy::new(mode)
            .with_tool_requirement("WebFetch", PermissionMode::ReadOnly)
            .with_permission_rules(&rules)
    }

    const DENIED_OUTRIGHT_INPUTS: [&str; 4] = [
        "{}",
        r#"{"url":"https://docs.rs/serde"}"#,
        r#"{"url":"https://example.com/"}"#,
        "not json",
    ];

    #[test]
    fn denies_every_call_reads_whole_tool_rules_only() {
        for (what, deny, allow, ordered, outright) in denied_outright_cases() {
            let policy = denied_outright_policy(PermissionMode::DangerFullAccess, &deny, &allow, &ordered);
            assert_eq!(policy.denies_every_call("WebFetch"), outright, "{what}");
            assert_eq!(policy.denies_every_call("web_fetch"), outright, "{what}: the tool under its key");
        }
    }

    /// Hidden but allowed must never happen: a tool the model is not offered
    /// is one every call of which is refused, in every mode, with a hook
    /// saying allow and a person who would say yes.
    #[test]
    fn a_tool_denied_outright_is_refused_in_every_mode_and_for_every_input() {
        use super::PermissionContext;
        let modes = [
            PermissionMode::ReadOnly,
            PermissionMode::WorkspaceWrite,
            PermissionMode::DangerFullAccess,
            PermissionMode::Prompt,
            PermissionMode::Allow,
        ];
        for (what, deny, allow, ordered, _) in denied_outright_cases() {
            for mode in modes {
                let policy = denied_outright_policy(mode, &deny, &allow, &ordered);
                if !policy.denies_every_call("WebFetch") {
                    continue;
                }
                for input in DENIED_OUTRIGHT_INPUTS {
                    let mut yes = RecordingPrompter { seen: Vec::new(), allow: true };
                    let hook_allows = PermissionContext::new(Some(PermissionOverride::Allow), None);
                    assert!(
                        matches!(
                            policy.authorize_with_context("WebFetch", input, &hook_allows, Some(&mut yes)),
                            PermissionOutcome::Deny { .. }
                        ),
                        "{what} · {mode:?} · {input}: hidden, so it must be refused"
                    );
                    assert!(policy.deny_reason("WebFetch", input).is_some(), "{what} · {mode:?} · {input}");
                }
            }
        }
    }

    /// Shown but refused must not happen by a rule: a tool the model is still
    /// offered lets at least one call through where the mode allows it.
    #[test]
    fn a_tool_not_denied_outright_lets_some_call_through() {
        for (what, deny, allow, ordered, _) in denied_outright_cases() {
            let policy = denied_outright_policy(PermissionMode::DangerFullAccess, &deny, &allow, &ordered);
            if policy.denies_every_call("WebFetch") {
                continue;
            }
            let passes = DENIED_OUTRIGHT_INPUTS.iter().any(|input| {
                let mut yes = RecordingPrompter { seen: Vec::new(), allow: true };
                policy.authorize("WebFetch", input, Some(&mut yes)) == PermissionOutcome::Allow
            });
            assert!(passes, "{what}: offered, so some call must pass");
        }
    }

    #[test]
    fn ordered_rules_supersede_legacy_category_vectors() {
        // Config load rejects mixing the two forms, but a directly-built policy
        // must still honor the documented contract: once ordered rules exist they
        // are the sole authority and the legacy deny vector is superseded.
        let config = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["edit_file(*.env)".to_string()], // legacy deny on dotenv files
            Vec::new(),
        )
        .with_rules(vec!["edit_file(*)=allow".to_string()]); // ordered allow-all
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("edit_file", PermissionMode::WorkspaceWrite)
            .with_permission_rules(&config);

        assert_eq!(
            policy.authorize("edit_file", r#"{"file_path":".env"}"#, None),
            PermissionOutcome::Allow
        );
    }

    /// A rule names its tool the way the person wrote it — Claude Code's
    /// `Bash(rm:*)`, a shouted `BASH(rm:*)`, a kebab `edit-file(...)` — and
    /// zo registers and calls the same tools as `bash` and `edit_file`. The
    /// rule holds whatever the case or the `-`/`_` spelling, as dispatch
    /// already reads a tool name (t-81312): in every list, the ordered form
    /// too, and on the enforcement layer's deny check.
    #[test]
    fn a_rule_holds_whatever_case_or_separator_it_names_its_tool_in() {
        let rm = r#"{"command":"rm -rf x"}"#;
        for deny in ["Bash(rm:*)", "BASH(rm:*)"] {
            let rules =
                RuntimePermissionRuleConfig::new(Vec::new(), vec![deny.to_string()], Vec::new());
            let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_permission_rules(&rules);
            assert!(
                matches!(
                    policy.authorize("bash", rm, None),
                    PermissionOutcome::Deny { ref reason } if reason.contains(deny)
                ),
                "deny {deny} let bash run `rm -rf x`"
            );
            assert!(
                policy.deny_reason("bash", rm).is_some(),
                "the enforcement layer's deny check missed {deny}"
            );
            assert_eq!(
                policy.authorize("bash", r#"{"command":"ls"}"#, None),
                PermissionOutcome::Allow,
                "deny {deny} stopped a command it does not name"
            );
        }

        let ordered = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
            .with_rules(vec!["Bash(rm:*)=deny".to_string()]);
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&ordered);
        assert!(
            matches!(policy.authorize("bash", rm, None), PermissionOutcome::Deny { .. }),
            "the ordered rule Bash(rm:*)=deny let bash run `rm -rf x`"
        );

        let ask = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["edit-file(*.env)".to_string()],
            vec!["Bash(git push:*)".to_string()],
        );
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_tool_requirement("edit_file", PermissionMode::WorkspaceWrite)
            .with_permission_rules(&ask);
        let mut prompter = RecordingPrompter {
            seen: Vec::new(),
            allow: false,
        };
        assert!(matches!(
            policy.authorize("bash", r#"{"command":"git push origin"}"#, Some(&mut prompter)),
            PermissionOutcome::Deny { .. }
        ));
        assert_eq!(prompter.seen.len(), 1, "ask Bash(git push:*) did not ask before bash ran");
        assert!(
            matches!(
                policy.authorize("edit_file", r#"{"file_path":".env"}"#, None),
                PermissionOutcome::Deny { ref reason } if reason.contains("edit-file(*.env)")
            ),
            "deny edit-file(*.env) let edit_file write .env"
        );
    }

    /// The allow side of the same rule: `Bash(git:*)` — the form every one
    /// of a person's Claude Code allow lines takes — lets `bash` run
    /// `git status` without a prompt, where a session would otherwise ask.
    #[test]
    fn an_allow_rule_naming_bash_as_claude_code_does_allows_the_call() {
        let rules =
            RuntimePermissionRuleConfig::new(vec!["Bash(git:*)".to_string()], Vec::new(), Vec::new());
        let policy = PermissionPolicy::new(PermissionMode::Prompt)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_permission_rules(&rules);

        assert_eq!(
            policy.authorize("bash", r#"{"command":"git status"}"#, None),
            PermissionOutcome::Allow,
            "allow Bash(git:*) did not let bash run `git status`"
        );
        assert!(
            matches!(
                policy.authorize("bash", r#"{"command":"npm test"}"#, None),
                PermissionOutcome::Deny { .. }
            ),
            "allow Bash(git:*) let bash run a command it does not name"
        );
    }

    /// What a front end needs to warn of a rule no tool answers to: each
    /// rule, its list, and the tool name as the person wrote it — the
    /// ordered form without its `=action`.
    #[test]
    fn rule_tool_names_give_each_rules_list_and_tool_as_written() {
        use super::{rule_tool_names, RuleToolName};

        let category = RuntimePermissionRuleConfig::new(
            vec!["Bash(git:*)".to_string()],
            vec![" Edti(x) ".to_string(), "WebFetch".to_string()],
            vec!["mcp__x__y(*)".to_string()],
        );
        assert_eq!(
            rule_tool_names(&category),
            vec![
                RuleToolName { list: "allow", rule: "Bash(git:*)", tool: "Bash" },
                RuleToolName { list: "deny", rule: " Edti(x) ", tool: "Edti" },
                RuleToolName { list: "deny", rule: "WebFetch", tool: "WebFetch" },
                RuleToolName { list: "ask", rule: "mcp__x__y(*)", tool: "mcp__x__y" },
            ]
        );

        let ordered = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new())
            .with_rules(vec!["Edit(FOO=bar)=deny".to_string(), "no-action".to_string()]);
        assert_eq!(
            rule_tool_names(&ordered),
            vec![RuleToolName { list: "rules", rule: "Edit(FOO=bar)=deny", tool: "Edit" }]
        );
    }

    #[test]
    fn decision_rule_spec_parsing_reports_actionable_errors() {
        use super::{PermissionRuleSpecError, parse_decision_rule, validate_decision_rule_spec};

        assert!(parse_decision_rule("bash(git *)=allow").is_ok());
        // Subjects may contain '=' because we split on the final '='.
        assert!(parse_decision_rule("bash(FOO=bar)=deny").is_ok());

        assert_eq!(
            validate_decision_rule_spec("bash(git *)"),
            Err(PermissionRuleSpecError::MissingAction {
                spec: "bash(git *)".to_string()
            })
        );
        assert_eq!(
            validate_decision_rule_spec("bash(git *)=maybe"),
            Err(PermissionRuleSpecError::UnknownAction {
                spec: "bash(git *)=maybe".to_string(),
                action: "maybe".to_string()
            })
        );
    }

    /// A call through the wrapper, as a model sends it.
    fn through_the_wrapper(name: &str, arguments: &serde_json::Value) -> String {
        serde_json::json!({ "name": name, "input": arguments }).to_string()
    }

    /// The wrapper is an address and grants nothing: a call through it is
    /// judged as the call it carries, to the letter of what a call by name
    /// gets. It used to be judged as the wrapper itself — a tool any mode may
    /// run and no rule names — so a write passed a read-only session and a
    /// denied command passed its deny rule, since the foreground registry
    /// carries no enforcer to judge the carried call a second time.
    #[test]
    fn a_call_through_the_wrapper_is_judged_as_the_call_it_carries() {
        use core_types::tool_names::CAPABILITY_INVOKE;
        use serde_json::json;

        let rules = RuntimePermissionRuleConfig::new(
            Vec::new(),
            vec!["bash(rm -rf:*)".to_string(), "WebFetch".to_string()],
            Vec::new(),
        );
        for mode in [
            PermissionMode::ReadOnly,
            PermissionMode::WorkspaceWrite,
            PermissionMode::DangerFullAccess,
            PermissionMode::Prompt,
            PermissionMode::Allow,
        ] {
            let policy = PermissionPolicy::new(mode)
                .with_tool_requirement(CAPABILITY_INVOKE, PermissionMode::ReadOnly)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_tool_requirement("read_file", PermissionMode::ReadOnly)
                .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
                .with_tool_requirement("browser", PermissionMode::DangerFullAccess)
                .with_tool_requirement("WebFetch", PermissionMode::ReadOnly)
                .with_permission_rules(&rules);
            // The name and input a model sends, and the call zo stores for
            // them: a core tool's under its handler's name and fields.
            let calls = [
                ("read_file", json!({"path": "notes.txt"}), "read_file", json!({"path": "notes.txt"})),
                ("Read", json!({"file_path": "notes.txt"}), "read_file", json!({"path": "notes.txt"})),
                ("Write", json!({"file_path": "notes.txt"}), "write_file", json!({"path": "notes.txt"})),
                ("Bash", json!({"command": "git status --short"}), "bash", json!({"command": "git status --short"})),
                ("bash", json!({"command": "rm -rf build"}), "bash", json!({"command": "rm -rf build"})),
                ("browser", json!({}), "browser", json!({})),
                ("WebFetch", json!({"url": "https://example.com"}), "WebFetch", json!({"url": "https://example.com"})),
                ("NoSuchTool", json!({}), "NoSuchTool", json!({})),
            ];
            for (sent, arguments, stored, stored_arguments) in calls {
                assert_eq!(
                    policy.authorize(CAPABILITY_INVOKE, &through_the_wrapper(sent, &arguments), None),
                    policy.authorize(stored, &stored_arguments.to_string(), None),
                    "{mode:?}: `{sent}` through the wrapper, with nobody to ask"
                );
                let mut through = RecordingPrompter { seen: Vec::new(), allow: true };
                let mut by_name = RecordingPrompter { seen: Vec::new(), allow: true };
                assert_eq!(
                    policy.authorize(CAPABILITY_INVOKE, &through_the_wrapper(sent, &arguments), Some(&mut through)),
                    policy.authorize(stored, &stored_arguments.to_string(), Some(&mut by_name)),
                    "{mode:?}: `{sent}` through the wrapper, with a person to ask"
                );
                assert_eq!(
                    through.seen, by_name.seen,
                    "{mode:?}: `{sent}`: the question is about the call that runs"
                );
            }
        }

        // The two the old judgment let through, said outright.
        let read_only = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement(CAPABILITY_INVOKE, PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);
        assert!(
            matches!(
                read_only.authorize(
                    CAPABILITY_INVOKE,
                    &through_the_wrapper("write_file", &json!({"path": "notes.txt", "content": "x"})),
                    None
                ),
                PermissionOutcome::Deny { .. }
            ),
            "a read-only session writes nothing through the wrapper"
        );
        let denied = PermissionPolicy::new(PermissionMode::DangerFullAccess)
            .with_tool_requirement(CAPABILITY_INVOKE, PermissionMode::ReadOnly)
            .with_permission_rules(&rules);
        let PermissionOutcome::Deny { reason } = denied.authorize(
            CAPABILITY_INVOKE,
            &through_the_wrapper("bash", &json!({"command": "rm -rf build"})),
            None,
        ) else {
            panic!("a deny rule did not meet the command the wrapper carried");
        };
        assert!(reason.contains("rm -rf"), "the rule is named: {reason}");
    }

    /// A wrapper that carries nothing is judged as the wrapper: the executor
    /// answers it with what to send and runs nothing. The input is read as the
    /// executor reads it, so a slip the executor mends does not hide the call
    /// inside.
    #[test]
    fn a_wrapper_that_carries_nothing_is_the_wrapper_and_a_mended_one_is_read() {
        use core_types::tool_names::CAPABILITY_INVOKE;

        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement(CAPABILITY_INVOKE, PermissionMode::ReadOnly)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);
        for nothing in [
            "{}",
            "",
            r#"{"name":"  "}"#,
            r#"{"name":"CapabilityInvoke","input":{"name":"write_file","input":{"path":"a"}}}"#,
            r#"{"name":"write_file","input":"path=a"}"#,
        ] {
            assert_eq!(super::carried_call(CAPABILITY_INVOKE, nothing), None, "{nothing}");
            assert_eq!(
                policy.authorize(CAPABILITY_INVOKE, nothing, None),
                PermissionOutcome::Allow,
                "{nothing}"
            );
        }
        assert_eq!(super::carried_call("write_file", r#"{"name":"bash"}"#), None, "no other tool is a wrapper");

        for mended in [
            r#"{"name":"write_file","input":{"path":"a","content":"x"},}"#.to_string(),
            "```json\n{\"name\":\"write_file\",\"input\":{\"path\":\"a\"}}\n```".to_string(),
            serde_json::Value::String(r#"{"name":"write_file","input":{"path":"a"}}"#.to_string()).to_string(),
        ] {
            assert_eq!(
                super::carried_call(CAPABILITY_INVOKE, &mended).map(|(name, _)| name).as_deref(),
                Some("write_file"),
                "{mended}"
            );
            assert!(
                matches!(policy.authorize(CAPABILITY_INVOKE, &mended, None), PermissionOutcome::Deny { .. }),
                "{mended}"
            );
        }
    }
}
