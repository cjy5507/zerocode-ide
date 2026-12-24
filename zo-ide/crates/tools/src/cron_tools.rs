use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{
    from_value, maybe_enforce_permission_check, to_pretty_json, ToolContext, ToolError, ToolSpec,
};
use runtime::{
    team_cron_registry::{
        cron_zone, CronRegistry, CronWork, AUTOMATIC_SCHEDULER_NOTE, AUTOMATIC_SCHEDULER_STATUS,
    },
    PermissionMode,
};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) use runtime::team_cron_registry::{CronCreateInput, CronDeleteInput};

pub(crate) fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: runtime::schedule_guard::TOOL,
            description: "Register recurring idle-session work: exactly one prompt or workflow. A person at the session approves each schedule before it is registered; where nobody can be asked it is refused. A workflow is {spec: graphSpec, input?} or {library: name, input?}; its validated graph is frozen now and executed directly by the host each due slot, without a parent model turn. Agent graphs require max_agents and max_output_tokens budgets. Prompt crons retain their existing turn behavior.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "schedule": { "type": "string", "description": "Five-field cron read in this session's own time zone: minute hour day-of-month month day-of-week. The wall clock you write is the wall clock it fires on; the receipt names the zone. Runs come at least 15 minutes apart." },
                    "prompt": { "type": "string" },
                    "workflow": { "type": "object", "description": "Exactly one of {spec: graphSpec, input?} or {library: name, input?}. Graph mode only; the cron host owns runId/resumeFromRunId." },
                    "description": { "type": "string" }
                },
                "required": ["schedule"],
                "oneOf": [
                    { "required": ["prompt"], "not": { "required": ["workflow"] } },
                    { "required": ["workflow"], "not": { "required": ["prompt"] } }
                ],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
        },
        ToolSpec {
            name: runtime::schedule_guard::DELETE_TOOL,
            description: "Permanently remove a registered cron task record by ID (CronList names the IDs). A person at the session approves each deletion before it runs; where nobody can be asked it is refused.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "cron_id": { "type": "string" }
                },
                "required": ["cron_id"],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
        },
        ToolSpec {
            name: runtime::schedule_guard::LIST_TOOL,
            description: "List all registered cron task records, their next due time, the time zone their schedules are read in, and the scheduler status.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            required_permission: PermissionMode::ReadOnly,
        },
    ]
}

pub(crate) fn dispatch(
    ctx: &ToolContext,
    enforcer: Option<&runtime::permission_enforcer::PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    match name {
        runtime::schedule_guard::TOOL => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<CronCreateInput>(input)
                    .and_then(|parsed| run_cron_create(&ctx.crons, &parsed))
            }),
        ),
        runtime::schedule_guard::DELETE_TOOL => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<CronDeleteInput>(input)
                    .and_then(|parsed| run_cron_delete(&ctx.crons, &parsed))
            }),
        ),
        runtime::schedule_guard::LIST_TOOL => Some(
            maybe_enforce_permission_check(enforcer, name, input)
                .and_then(|()| run_cron_list(&ctx.crons)),
        ),
        _ => None,
    }
}

/// The session that owns this working directory runs due crons from its one
/// idle-time autonomy driver (`zo-ide`'s `autonomy::crons`, t-2901): when the
/// session is idle and a cron's local minute has come, a turn opens with the
/// cron's prompt and the run is recorded through this registry's transaction.
/// The receipt names that engine so the model does not wait for a turn from
/// somewhere else.
fn run_cron_create(crons: &CronRegistry, input: &CronCreateInput) -> Result<String, ToolError> {
    // What the call registers is judged in one place, which the schedule
    // guard asks a person by (`CronCreateInput::work`).
    let entry = match input.work().map_err(ToolError::InvalidInput)? {
        CronWork::Workflow(workflow) => {
            let snapshot = crate::workflow_tools::prepare_scheduled_graph(workflow)?;
            crons.create_workflow(&input.schedule, &snapshot, input.description.as_deref())
        }
        CronWork::Prompt(prompt) => crons.create(&input.schedule, prompt, input.description.as_deref()),
    }.map_err(ToolError::Execution)?;
    let next_due_at = crons
        .next_due_at(&entry.cron_id, now_secs())
        .map_err(ToolError::Execution)?;
    let zone = cron_zone();
    to_pretty_json(json!({
        "cron_id": entry.cron_id,
        "schedule": entry.schedule,
        "prompt": entry.prompt,
        "workflow": entry.workflow,
        "workflow_active_at": entry.workflow_active_at,
        "workflow_blocked_reason": entry.workflow_blocked_reason,
        "description": entry.description,
        "enabled": entry.enabled,
        "created_at": entry.created_at,
        "updated_at": entry.updated_at,
        "last_run_at": entry.last_run_at,
        "run_count": entry.run_count,
        "next_due_at": next_due_at,
        "time_zone": zone.label,
        "time_zone_utc_offset_secs": zone.offset_secs,
        "automatic_scheduler_status": AUTOMATIC_SCHEDULER_STATUS,
        "automatic_scheduler_note": AUTOMATIC_SCHEDULER_NOTE
    }))
}

fn run_cron_delete(crons: &CronRegistry, input: &CronDeleteInput) -> Result<String, ToolError> {
    match crons.delete(&input.cron_id) {
        Ok(entry) => to_pretty_json(json!({
            "cron_id": entry.cron_id,
            "schedule": entry.schedule,
            "status": "deleted",
            "message": "Cron entry permanently removed"
        })),
        Err(error) => Err(ToolError::Execution(error)),
    }
}

fn run_cron_list(crons: &CronRegistry) -> Result<String, ToolError> {
    let now = now_secs();
    let entries: Vec<_> = crons
        .list(false)
        .into_iter()
        .map(|entry| {
            let next_due_at = crons.next_due_at(&entry.cron_id, now).ok().flatten();
            json!({
                "cron_id": entry.cron_id,
                "schedule": entry.schedule,
                "prompt": entry.prompt,
                "workflow": entry.workflow,
        "workflow_active_at": entry.workflow_active_at,
        "workflow_blocked_reason": entry.workflow_blocked_reason,
                "description": entry.description,
                "enabled": entry.enabled,
                "run_count": entry.run_count,
                "last_run_at": entry.last_run_at,
                "created_at": entry.created_at,
                "updated_at": entry.updated_at,
                "next_due_at": next_due_at
            })
        })
        .collect();
    let count = entries.len();
    let zone = cron_zone();
    to_pretty_json(json!({
        "crons": entries,
        "count": count,
        "time_zone": zone.label,
        "time_zone_utc_offset_secs": zone.offset_secs,
        "automatic_scheduler_status": AUTOMATIC_SCHEDULER_STATUS,
        "automatic_scheduler_note": AUTOMATIC_SCHEDULER_NOTE
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parse_json(output: &str) -> Value {
        serde_json::from_str(output).expect("valid json output")
    }

    #[test]
    fn cron_create_rejects_invalid_schedule_and_empty_prompt() {
        let crons = CronRegistry::new_in_memory();

        let invalid_schedule = run_cron_create(
            &crons,
            &CronCreateInput {
                schedule: "@daily".to_string(),
                prompt: "daily check".to_string(),
                workflow: None,
                description: None,
            },
        )
        .expect_err("invalid schedule should fail");
        assert!(matches!(invalid_schedule, ToolError::InvalidInput(_)));

        let empty_prompt = run_cron_create(
            &crons,
            &CronCreateInput {
                schedule: "0 * * * *".to_string(),
                prompt: "  ".to_string(),
                workflow: None,
                description: None,
            },
        )
        .expect_err("empty prompt should fail");
        assert!(matches!(empty_prompt, ToolError::InvalidInput(_)));

        assert!(crons.is_empty());
    }

    #[test]
    fn cron_create_and_list_name_the_session_scheduler() {
        let crons = CronRegistry::new_in_memory();
        let output = run_cron_create(
            &crons,
            &CronCreateInput {
                schedule: "  */15 * * * *  ".to_string(),
                prompt: "  Check health  ".to_string(),
                workflow: None,
                description: Some("health".to_string()),
            },
        )
        .expect("cron create should succeed");

        let created = parse_json(&output);
        assert_eq!(created["schedule"], "*/15 * * * *");
        assert_eq!(created["prompt"], "Check health");
        assert_eq!(created["automatic_scheduler_status"], "session_idle");
        assert!(created["next_due_at"].as_u64().is_some());
        assert_eq!(created["run_count"], 0);
        // The receipt says which wall clock it read the five fields against.
        let zone = cron_zone();
        assert_eq!(created["time_zone"], zone.label);
        assert_eq!(created["time_zone_utc_offset_secs"], zone.offset_secs);

        let list = parse_json(&run_cron_list(&crons).expect("cron list"));
        assert_eq!(list["count"], 1);
        assert_eq!(list["automatic_scheduler_status"], "session_idle", "said once for the whole list");
        let first = &list["crons"].as_array().expect("crons array")[0];
        assert!(first["next_due_at"].as_u64().is_some());
        assert!(first["updated_at"].as_u64().is_some());
        assert_eq!(list["time_zone"], zone.label);
        assert_eq!(list["time_zone_utc_offset_secs"], zone.offset_secs);
    }

    fn scheduled_check_graph() -> Value {
        json!({"spec":{
            "name":"scheduled-check", "mode":"graph",
            "graph":{"entry":"check", "max_steps":2, "nodes":[
                {"kind":"check", "id":"check", "command":"true", "on_pass":"done", "on_fail":"done"},
                {"kind":"end", "id":"done", "status":"completed"}
            ]}
        }})
    }

    /// The floor the tool's schema names is the one the call is judged by,
    /// and a call under it is refused in the floor's words, registering
    /// nothing.
    #[test]
    fn cron_create_names_its_floor_and_refuses_a_schedule_under_it() {
        let floor = runtime::team_cron_registry::ASKED_SCHEDULE_FLOOR_MINUTES;
        let spec = cron_tool_specs()
            .into_iter()
            .find(|spec| spec.name == runtime::schedule_guard::TOOL)
            .expect("the cron tool");
        let said = spec.input_schema["properties"]["schedule"]["description"].as_str().unwrap_or_default();
        assert!(said.contains(&format!("at least {floor} minutes apart")), "{said}");

        let crons = CronRegistry::new_in_memory();
        let input: CronCreateInput = serde_json::from_value(json!({
            "schedule":"*/5 * * * *", "prompt":"poll the build"
        })).unwrap();
        let refused = run_cron_create(&crons, &input).expect_err("under the floor").to_string();
        assert!(refused.contains(&format!("no closer together than {floor} minutes")), "{refused}");
        assert_eq!(crons.len(), 0, "nothing is registered");
    }

    #[test]
    fn cron_create_freezes_graph_and_lists_the_typed_action() {
        let crons = CronRegistry::new_in_memory();
        let input: CronCreateInput = serde_json::from_value(json!({
            "schedule":"*/15 * * * *", "workflow":scheduled_check_graph()
        })).unwrap();
        assert!(input.prompt.is_empty(), "workflow registration needs no fake prompt");
        let created = parse_json(&run_cron_create(&crons, &input).unwrap());
        assert_eq!(created["workflow"]["spec"]["mode"], "graph");
        assert_eq!(created["workflow"]["input"], Value::Null);
        let listed = parse_json(&run_cron_list(&crons).unwrap());
        assert_eq!(listed["crons"][0]["workflow"], created["workflow"]);
        let mut ambiguous = input;
        ambiguous.prompt = "also run this prompt".to_string();
        assert!(run_cron_create(&crons, &ambiguous).is_err());
        assert_eq!(crons.len(), 1);
    }
}
