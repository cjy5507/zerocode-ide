mod agent_tool;
mod apply;
mod canonical;
mod custom_decisions;
mod evidence;
mod infer;
mod jev_gate;
#[cfg(test)]
mod jev_mock;
mod metadata;
pub mod jev_summary;
mod planner;
mod seat_mode;
mod settings;
mod shadow_ledger;
mod rerank_shadow;
#[cfg(test)]
mod question_discovery;
#[cfg(test)]
mod review_replay;
#[cfg(test)]
mod skills_impact;
mod skill_search;
mod shape;
mod shape_words;
mod tool_guard;
mod step_effort;
mod turn;
mod turn_reads;

#[cfg(test)]
mod tests;

pub(crate) use agent_tool::{
    attachments_of as jev_attachments_of, decide_with_media as jev_decide_with_media, judgment_reads_media,
};
pub use agent_tool::{
    agent_tool_path, decide as jev_decide, AgentToolRow, JevAnswer, JevCaller, JevInvalid,
    JevQuestion, JevShape, JevVerdict, ScoredItem, AGENT_TOOL_FILE, AGENT_TOOL_OUTCOME_ANSWERED,
};
pub use custom_decisions::{
    decide as custom_decide, decide_with as custom_decide_with, note_turn_ended, pending_turn_end_lines,
    turn_end_lines_delivered, CustomVerdict, TurnEndLines, TURN_END_LINES_PREFIX,
};
pub(crate) use apply::{
    apply_planner_bound_judged_agents, apply_smart_models_to_spawn_input_with_auto_types,
    route_source_label, smart_parent_model_for_agent,
    smart_parent_model_for_agent_with_auto_type, ROUTE_DECISION_META_SMUGGLE_KEY,
    ROUTE_EFFORT_SMUGGLE_KEY, ROUTE_FALLBACK_MODELS_SMUGGLE_KEY, ROUTE_JUDGED_AGENT_SMUGGLE_KEY,
    ROUTE_MODEL_SMUGGLE_KEY, ROUTE_REASON_SMUGGLE_KEY, ROUTE_SIDEKICK_SMUGGLE_KEY,
};
pub(crate) use apply::route_source_is_a_persons;
pub(crate) use canonical::canonicalize_route_model_id;
pub use rerank_shadow::{
    note_recall_read, rerank_shadow_path, Judged, RerankLabelRow, RerankShadow, RerankShadowRow, ShownNote,
    RERANK_OUTCOME_ANSWERED, RERANK_OUTCOME_UNORDERABLE, RERANK_SHADOW_FILE,
};
pub use tool_guard::{
    command_guard_path, note_tool_guard_turn, tool_text_guard_path, CommandGuardLabelRow, CommandGuardRow,
    ToolGuardJudge, ToolTextGuardLabelRow, ToolTextGuardRow, COMMAND_GUARD_FILE, TOOL_GUARD_OUTCOME_ANSWERED,
    TOOL_TEXT_GUARD_FILE,
};
pub use skill_search::{
    note_loaded_skill, note_search_answer, search as skill_search, search_for_session as skill_search_for_session,
    skill_search_path, Chosen, Searched, SkillLabelRow, SkillRequestName, SkillSearchRow,
    SkillSuggestionJudge, SKILL_OUTCOME_ANSWERED, SKILL_SEARCH_DEADLINE, SKILL_SEARCH_FILE,
};
pub use step_effort::{
    judge_ledger as judge_step_effort_ledger, record_step_event, step_effort_path, step_effort_raised,
    step_effort_word, step_effort_word_in, JudgedAxis, StepEffortWord, StepJudgmentRow, StepSeat,
    JUDGMENT_ROW_KIND, STEP_EFFORT_FILE, STEP_EFFORT_SETTING, STEP_JUDGMENT_DEADLINE,
};
pub(crate) use settings::live_agent_model_policy;
pub use settings::{
    agent_tool_mode_from,
    jev_command_guard_mode_from, jev_tool_text_guard_mode_from,
    rerank_shadow_mode_from,
    skill_search_mode_from,
    RERANK_SHADOW_SETTING,
    cache_settings_for, cache_settings_from_root, CACHE_ANCHOR_TTL_ENV,
    smart_turn_routing_and_inventory_for, smart_turn_routing_for,
    SmartTurnRouting,
    merged_settings_root,
};
pub use turn::{
    assess_turn, user_named_model,
};

pub(crate) fn agent_task_has_write_intent(description: &str, prompt: &str) -> bool {
    infer::task_has_write_intent(description, prompt)
}
