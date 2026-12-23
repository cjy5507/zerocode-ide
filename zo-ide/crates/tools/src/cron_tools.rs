use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    from_value, maybe_enforce_permission_check, to_pretty_json, ToolContext, ToolError, ToolSpec,
};
use runtime::{
    task_registry::TaskRegistry,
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

#[derive(Debug, Deserialize, Default)]
pub(crate) struct CronRunDueInput {
    #[serde(default)]
    pub dry_run: bool,
}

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
        ToolSpec {
            name: "CronRunDue",
            description: "Manually enqueue due prompt crons as Created task records. Workflow crons are reported as automatic-only and left unclaimed for direct execution by the idle host. Does not execute agents or run tasks itself; missed prompt runs are coalesced to one task per cron per invocation.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dry_run": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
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
        "CronRunDue" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<CronRunDueInput>(input)
                    .and_then(|parsed| run_cron_run_due(&ctx.crons, &ctx.tasks, &parsed))
            }),
        ),
        _ => None,
    }
}

// The session that owns this working directory runs due crons from its one
// idle-time autonomy driver (`zo-ide`'s `autonomy::crons`, t-2901): when the
// session is idle and a cron's local minute has come, a turn opens with the
// cron's prompt and the run is recorded through this registry's transaction.
// `CronRunDue` stays as the by-hand path and sees such a run as already
// recorded. The receipt names that engine so the model does not wait for a
// turn from somewhere else.
const CRON_AUTOMATIC_SCHEDULER_STATUS: &str = AUTOMATIC_SCHEDULER_STATUS;
const CRON_AUTOMATIC_SCHEDULER_NOTE: &str = AUTOMATIC_SCHEDULER_NOTE;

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
    let scheduler_status = if entry.workflow.is_some() { "automatic_graph" } else { "manual_run_due" };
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
        "scheduler_status": scheduler_status,
        "automatic_scheduler_status": CRON_AUTOMATIC_SCHEDULER_STATUS,
        "automatic_scheduler_note": CRON_AUTOMATIC_SCHEDULER_NOTE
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
            let scheduler_status = if entry.workflow.is_some() { "automatic_graph" } else { "manual_run_due" };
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
                "next_due_at": next_due_at,
                "scheduler_status": scheduler_status,
                "automatic_scheduler_status": CRON_AUTOMATIC_SCHEDULER_STATUS,
                "automatic_scheduler_note": CRON_AUTOMATIC_SCHEDULER_NOTE
            })
        })
        .collect();
    let count = entries.len();
    let zone = cron_zone();
    to_pretty_json(json!({
        "crons": entries,
        "count": count,
        "time_zone": zone.label,
        "time_zone_utc_offset_secs": zone.offset_secs
    }))
}

fn run_cron_run_due(
    crons: &CronRegistry,
    tasks: &TaskRegistry,
    input: &CronRunDueInput,
) -> Result<String, ToolError> {
    run_cron_run_due_at(crons, tasks, input, now_secs())
}

fn run_cron_run_due_at(
    crons: &CronRegistry,
    tasks: &TaskRegistry,
    input: &CronRunDueInput,
    now: u64,
) -> Result<String, ToolError> {
    let all = crons.list(false);
    let enabled_count = all.iter().filter(|entry| entry.enabled).count();
    let due = crons.due_at(now);
    let mut runs = Vec::with_capacity(due.len());
    let mut created_task_ids = Vec::new();

    for due_entry in due {
        let cron_id = due_entry.entry.cron_id.clone();
        if due_entry.entry.workflow.is_some() {
            runs.push(json!({
                "cron_id": cron_id,
                "due_at": due_entry.due_at,
                "next_due_at_after_run": due_entry.next_due_at,
                "status": "automatic_only",
                "kind": "workflow",
                "task_id": null,
                "message": "registered graph remains due for direct execution by the idle host"
            }));
            continue;
        }
        if input.dry_run {
            runs.push(json!({
                "cron_id": cron_id,
                "due_at": due_entry.due_at,
                "next_due_at_after_run": due_entry.next_due_at,
                "status": "due",
                "task_id": null
            }));
            continue;
        }

        let description = format!(
            "Cron {} due at {}{}",
            cron_id,
            due_entry.due_at,
            due_entry
                .entry
                .description
                .as_deref()
                .map(|description| format!(" — {description}"))
                .unwrap_or_default()
        );
        let task = tasks.create(&due_entry.entry.prompt, Some(&description));
        let recorded = crons
            .record_due_run_at(&cron_id, due_entry.due_at)
            .map_err(|error| {
                let _ = tasks.remove(&task.task_id);
                ToolError::Execution(error)
            })?;
        if !recorded {
            let _ = tasks.remove(&task.task_id);
            runs.push(json!({
                "cron_id": cron_id,
                "due_at": due_entry.due_at,
                "next_due_at_after_run": due_entry.next_due_at,
                "status": "already_recorded",
                "task_id": null
            }));
            continue;
        }
        created_task_ids.push(task.task_id.clone());
        runs.push(json!({
            "cron_id": cron_id,
            "due_at": due_entry.due_at,
            "next_due_at_after_run": due_entry.next_due_at,
            "status": "enqueued",
            "task_id": task.task_id,
            "task_status": task.status
        }));
    }

    let due_count = runs.len();
    to_pretty_json(json!({
        "checked_at": now,
        "dry_run": input.dry_run,
        "scheduler_status": "manual_run_due",
        "automatic_scheduler_status": CRON_AUTOMATIC_SCHEDULER_STATUS,
        "automatic_scheduler_note": CRON_AUTOMATIC_SCHEDULER_NOTE,
        "total_crons": all.len(),
        "enabled_crons": enabled_count,
        "due_count": due_count,
        "skipped_disabled": all.len().saturating_sub(enabled_count),
        "skipped_not_due": enabled_count.saturating_sub(due_count),
        "created_task_ids": created_task_ids,
        "runs": runs,
        "message": if input.dry_run {
            "Due cron records previewed; no tasks were created"
        } else {
            "Due prompt crons were enqueued as Created task records; workflow crons remain due for the idle host; no execution was started"
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::task_registry::TaskStatus;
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
        assert_eq!(created["scheduler_status"], "manual_run_due");
        assert_eq!(created["automatic_scheduler_status"], "session_idle");
        assert!(created["next_due_at"].as_u64().is_some());
        assert_eq!(created["run_count"], 0);
        // The receipt says which wall clock it read the five fields against.
        let zone = cron_zone();
        assert_eq!(created["time_zone"], zone.label);
        assert_eq!(created["time_zone_utc_offset_secs"], zone.offset_secs);

        let list = parse_json(&run_cron_list(&crons).expect("cron list"));
        assert_eq!(list["count"], 1);
        let first = &list["crons"].as_array().expect("crons array")[0];
        assert_eq!(first["scheduler_status"], "manual_run_due");
        assert_eq!(first["automatic_scheduler_status"], "session_idle");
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
        assert_eq!(created["scheduler_status"], "automatic_graph");
        assert_eq!(created["workflow"]["spec"]["mode"], "graph");
        assert_eq!(created["workflow"]["input"], Value::Null);
        let listed = parse_json(&run_cron_list(&crons).unwrap());
        assert_eq!(listed["crons"][0]["workflow"], created["workflow"]);
        assert_eq!(listed["crons"][0]["scheduler_status"], "automatic_graph");
        let mut ambiguous = input;
        ambiguous.prompt = "also run this prompt".to_string();
        assert!(run_cron_create(&crons, &ambiguous).is_err());
        assert_eq!(crons.len(), 1);
    }

    #[test]
    fn manual_run_due_leaves_graph_slot_unclaimed_and_preserves_prompt_crons() {
        let crons = CronRegistry::new_in_memory();
        let tasks = TaskRegistry::new_in_memory();
        let now = 1_700_000_040;
        let graph = crate::workflow_tools::prepare_scheduled_graph(&scheduled_check_graph()).unwrap();
        let workflow = crons.create_workflow_at("* * * * *", &graph, None, now).unwrap();
        let prompt = crons.create_at("* * * * *", "prompt task", None, now).unwrap();
        for dry_run in [true, false] {
            let result = parse_json(&run_cron_run_due_at(&crons, &tasks, &CronRunDueInput { dry_run }, now).unwrap());
            let graph_run = result["runs"].as_array().unwrap().iter()
                .find(|run| run["cron_id"] == workflow.cron_id).unwrap();
            assert_eq!(graph_run["status"], "automatic_only");
            assert_eq!(graph_run["task_id"], Value::Null);
            assert_eq!(crons.get(&workflow.cron_id).unwrap().run_count, 0);
        }
        assert_eq!(tasks.len(), 1);
        assert_eq!(crons.get(&prompt.cron_id).unwrap().run_count, 1);
        assert_eq!(crons.due_at(now).len(), 1);
        assert_eq!(crons.due_at(now)[0].entry.cron_id, workflow.cron_id);
    }

    #[test]
    fn cron_run_due_previews_and_enqueues_due_tasks_idempotently() {
        // The fixtures below name a Monday 09:00 the way a person writes it, and
        // a schedule is read against the host's own zone — so the instants are
        // the ones whose *wall clock* is that Monday, wherever this runs.
        let wall_to_instant =
            |wall: u64| wall.saturating_add_signed(cron_zone().offset_secs.saturating_neg());
        let now = wall_to_instant(1_704_099_900); // local 2024-01-01 09:05, Monday.
        let due_at = wall_to_instant(1_704_099_600); // local 2024-01-01 09:00, Monday.
        let root = std::env::temp_dir().join(format!(
            "cron-run-due-tool-test-{}-{}",
            now,
            std::process::id()
        ));
        let path = root.join("crons.json");
        std::fs::create_dir_all(&root).expect("create temp root");
        std::fs::write(
            &path,
            json!({
                "counter": 3,
                "entries": {
                    "cron_due": {
                        "cron_id": "cron_due",
                        "schedule": "0 9 * JAN MON",
                        "prompt": "due prompt",
                        "description": "due description",
                        "enabled": true,
                        "created_at": now - 3600,
                        "updated_at": now - 3600,
                        "last_run_at": null,
                        "run_count": 0
                    },
                    "cron_not_due": {
                        "cron_id": "cron_not_due",
                        "schedule": "0 10 * JAN MON",
                        "prompt": "not due prompt",
                        "description": null,
                        "enabled": true,
                        "created_at": now - 3600,
                        "updated_at": now - 3600,
                        "last_run_at": null,
                        "run_count": 0
                    },
                    "cron_disabled": {
                        "cron_id": "cron_disabled",
                        "schedule": "0 9 * JAN MON",
                        "prompt": "disabled prompt",
                        "description": null,
                        "enabled": false,
                        "created_at": now - 3600,
                        "updated_at": now - 3600,
                        "last_run_at": null,
                        "run_count": 0
                    }
                }
            })
            .to_string(),
        )
        .expect("write cron registry");

        let crons = CronRegistry::with_persistence_path(Some(path.clone()));
        let tasks = TaskRegistry::new_in_memory();
        let preview = parse_json(
            &run_cron_run_due_at(&crons, &tasks, &CronRunDueInput { dry_run: true }, now)
                .expect("dry run should succeed"),
        );
        assert!(preview["dry_run"].as_bool().unwrap());
        assert_eq!(preview["due_count"], 1);
        assert_eq!(preview["created_task_ids"].as_array().unwrap().len(), 0);
        assert_eq!(tasks.len(), 0);
        assert_eq!(crons.get("cron_due").unwrap().run_count, 0);

        let output = parse_json(
            &run_cron_run_due_at(&crons, &tasks, &CronRunDueInput { dry_run: false }, now)
                .expect("run due should succeed"),
        );
        assert_eq!(output["scheduler_status"], "manual_run_due");
        assert_eq!(output["automatic_scheduler_status"], "session_idle");
        assert_eq!(output["due_count"], 1);
        let task_id = output["created_task_ids"].as_array().unwrap()[0]
            .as_str()
            .unwrap();
        let task = tasks.get(task_id).expect("created task");
        assert_eq!(task.prompt, "due prompt");
        assert_eq!(task.status, TaskStatus::Created);
        let due_cron = crons.get("cron_due").expect("due cron");
        assert_eq!(due_cron.run_count, 1);
        assert_eq!(due_cron.last_run_at, Some(due_at));

        let duplicate = parse_json(
            &run_cron_run_due_at(&crons, &tasks, &CronRunDueInput { dry_run: false }, now)
                .expect("duplicate due run should succeed"),
        );
        assert_eq!(duplicate["due_count"], 0);
        assert_eq!(tasks.len(), 1);
        assert_eq!(crons.get("cron_due").unwrap().run_count, 1);

        std::fs::remove_dir_all(root).expect("cleanup temp dir");
    }
}
