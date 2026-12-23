//! Read-only workflow run inspector (C3).
//!
//! Owns timeline/list views over the runs' event logs. This module never
//! writes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};

use super::cache::workflow_store_dir;
use super::progress::{event_log_terminal_status, read_event_log, read_event_log_at};
use super::{WorkflowEventKind, WorkflowEventRecord};
use crate::ToolError;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const RAW_TAIL_LIMIT: usize = 100;

#[derive(Debug, Deserialize)]
struct WorkflowRunsInput {
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

pub(crate) fn run(input: &Value) -> Result<String, ToolError> {
    let input: WorkflowRunsInput = serde_json::from_value(input.clone())
        .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    let output = if let Some(run_id) = input.run_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        show_run(run_id, &read_event_log(run_id))
    } else {
        list_runs(workflow_store_dir().as_deref(), clamp_limit(input.limit))
    };
    crate::to_pretty_json(output)
}

fn clamp_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// The newest `limit` runs that have a log in `dir`, by their last event.
fn list_runs(dir: Option<&Path>, limit: usize) -> Value {
    let mut rows = dir.map(run_rows).unwrap_or_default();
    let last_ts_ms = |events: &[WorkflowEventRecord]| events.last().map_or(0, |record| record.ts_ms);
    rows.sort_by(|(left_id, left), (right_id, right)| {
        last_ts_ms(right)
            .cmp(&last_ts_ms(left))
            .then_with(|| left_id.cmp(right_id))
    });
    rows.truncate(limit);
    let runs: Vec<Value> = rows
        .iter()
        .map(|(run_id, events)| run_list_entry(run_id, events))
        .collect();
    json!({ "runs": runs, "count": runs.len() })
}

/// The id and the events of every run with a log in `dir`.
fn run_rows(dir: &Path) -> Vec<(String, Vec<WorkflowEventRecord>)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let run_id = jsonl_run_id(&path)?;
            let events = read_event_log_at(&path);
            (!events.is_empty()).then_some((run_id, events))
        })
        .collect()
}

fn jsonl_run_id(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".events.jsonl").map(str::to_string)
}

fn run_list_entry(run_id: &str, events: &[WorkflowEventRecord]) -> Value {
    let started = started_summary(events);
    json!({
        "run_id": run_id,
        "event_count": events.len(),
        "first_ts_ms": events.first().map_or(0, |record| record.ts_ms),
        "last_ts_ms": events.last().map_or(0, |record| record.ts_ms),
        "status": derive_status(events),
        "workflow": started.get("name").cloned().unwrap_or(Value::Null),
        "description": started.get("description").cloned().unwrap_or(Value::Null),
        "mode": started.get("mode").cloned().unwrap_or(Value::Null),
        "phase_count": started.get("phase_count").cloned().unwrap_or(Value::Null),
    })
}

fn started_summary(events: &[WorkflowEventRecord]) -> serde_json::Map<String, Value> {
    events
        .iter()
        .find_map(|record| match &record.event {
            WorkflowEventKind::Started {
                name,
                description,
                mode,
                phases,
            } => Some(json!({
                "name": name,
                "description": description,
                "mode": mode,
                "phase_count": phases.len(),
            })),
            _ => None,
        })
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn derive_status(events: &[WorkflowEventRecord]) -> String {
    event_log_terminal_status(events).unwrap_or_else(|| "running/incomplete".to_string())
}

fn show_run(run_id: &str, events: &[WorkflowEventRecord]) -> Value {
    let total_events = events.len();
    let started_ts_ms = events.first().map(|record| record.ts_ms);
    let finished_ts_ms = events
        .iter()
        .rev()
        .find(|record| matches!(record.event, WorkflowEventKind::Finished { .. }))
        .map(|record| record.ts_ms);
    let tail_start = total_events.saturating_sub(RAW_TAIL_LIMIT);
    let tail: Vec<Value> = events
        .iter()
        .skip(tail_start)
        .filter_map(|record| serde_json::to_value(record).ok())
        .collect();
    json!({
        "run_id": run_id,
        "status": derive_status(events),
        "started_ts_ms": started_ts_ms,
        "finished_ts_ms": finished_ts_ms,
        "workflow": started_summary(events),
        "phases": phase_summaries(events),
        "agents_by_phase": agents_by_phase(events),
        "findings": finding_events(events),
        "events": tail,
        "total_events": total_events,
    })
}

fn phase_summaries(events: &[WorkflowEventRecord]) -> Vec<Value> {
    #[derive(Default)]
    struct PhaseState {
        id: String,
        kind: Option<String>,
        enters: Vec<Value>,
        done: Option<Value>,
        resumed: bool,
    }

    let mut phases: BTreeMap<String, PhaseState> = BTreeMap::new();
    let mut order = Vec::new();
    let ensure_phase = |id: &str,
                        kind: Option<&str>,
                        phases: &mut BTreeMap<String, PhaseState>,
                        order: &mut Vec<String>| {
        if !phases.contains_key(id) {
            order.push(id.to_string());
        }
        let phase = phases.entry(id.to_string()).or_default();
        phase.id = id.to_string();
        if let Some(kind) = kind {
            phase.kind = Some(kind.to_string());
        }
    };

    for record in events {
        match &record.event {
            WorkflowEventKind::Started { phases: skeleton, .. } => {
                for phase in skeleton {
                    ensure_phase(&phase.id, Some(&phase.kind), &mut phases, &mut order);
                }
            }
            WorkflowEventKind::PhaseEnter { id, round } => {
                ensure_phase(id, None, &mut phases, &mut order);
                if let Some(phase) = phases.get_mut(id) {
                    phase.enters.push(json!({ "seq": record.seq, "ts_ms": record.ts_ms, "round": round }));
                }
            }
            WorkflowEventKind::PhaseDone {
                id,
                completed,
                failed,
                still_running,
                carried,
                retried,
                skipped,
            } => {
                ensure_phase(id, None, &mut phases, &mut order);
                if let Some(phase) = phases.get_mut(id) {
                    phase.done = Some(json!({
                        "seq": record.seq,
                        "ts_ms": record.ts_ms,
                        "completed": completed,
                        "failed": failed,
                        "still_running": still_running,
                        "carried": carried,
                        "retried": retried,
                        "skipped": skipped,
                    }));
                }
            }
            WorkflowEventKind::PhaseResumed { id } => {
                ensure_phase(id, None, &mut phases, &mut order);
                if let Some(phase) = phases.get_mut(id) {
                    phase.resumed = true;
                }
            }
            _ => {}
        }
    }

    order
        .into_iter()
        .filter_map(|id| phases.remove(&id))
        .map(|phase| {
            json!({
                "id": phase.id,
                "kind": phase.kind,
                "status": phase.done.as_ref().map_or(if phase.resumed { "resumed" } else { "running/incomplete" }, |_| "done"),
                "enters": phase.enters,
                "done": phase.done,
                "resumed": phase.resumed,
            })
        })
        .collect()
}

fn agents_by_phase(events: &[WorkflowEventRecord]) -> Value {
    let mut spawned: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut done: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for record in events {
        match &record.event {
            WorkflowEventKind::AgentsSpawned { phase_id, agent_ids } => {
                spawned
                    .entry(phase_id.clone())
                    .or_default()
                    .extend(agent_ids.iter().cloned());
            }
            WorkflowEventKind::AgentDone {
                phase_id,
                agent_id,
                status,
            } => done.entry(phase_id.clone()).or_default().push(json!({
                "seq": record.seq,
                "ts_ms": record.ts_ms,
                "agent_id": agent_id,
                "status": status,
            })),
            _ => {}
        }
    }

    let phase_ids: BTreeSet<String> = spawned.keys().chain(done.keys()).cloned().collect();
    let mut out = serde_json::Map::new();
    for phase_id in phase_ids {
        let spawned_ids: Vec<String> = spawned
            .remove(&phase_id)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let done_events = done.remove(&phase_id).unwrap_or_default();
        out.insert(
            phase_id,
            json!({
                "spawned_count": spawned_ids.len(),
                "spawned": spawned_ids,
                "done_count": done_events.len(),
                "done": done_events,
            }),
        );
    }
    Value::Object(out)
}

fn finding_events(events: &[WorkflowEventRecord]) -> Vec<Value> {
    let mut out = Vec::new();
    for record in events {
        match &record.event {
            WorkflowEventKind::FindingQueued { phase_id, finding_id } => out.push(json!({
                "kind": "finding_queued", "seq": record.seq, "ts_ms": record.ts_ms,
                "phase_id": phase_id, "finding_id": finding_id,
            })),
            WorkflowEventKind::SelectiveRetryStarted { phase_id, finding_id } => out.push(json!({
                "kind": "selective_retry_started", "seq": record.seq, "ts_ms": record.ts_ms,
                "phase_id": phase_id, "finding_id": finding_id,
            })),
            WorkflowEventKind::FindingBlocked { phase_id, finding_id, reason } => out.push(json!({
                "kind": "finding_blocked", "seq": record.seq, "ts_ms": record.ts_ms,
                "phase_id": phase_id, "finding_id": finding_id, "reason": reason,
            })),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow_tools::progress::EventPhase;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zo-workflow-runs-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn record(run_id: &str, seq: u64, event: WorkflowEventKind) -> WorkflowEventRecord {
        WorkflowEventRecord {
            schema: 1,
            run_id: run_id.to_string(),
            seq,
            ts_ms: seq + 10,
            event,
        }
    }

    fn started(run_id: &str, seq: u64, phase_ids: &[&str]) -> WorkflowEventRecord {
        record(
            run_id,
            seq,
            WorkflowEventKind::Started {
                name: format!("wf-{run_id}"),
                description: "desc".to_string(),
                mode: "phases".to_string(),
                phases: phase_ids
                    .iter()
                    .map(|id| EventPhase {
                        id: (*id).to_string(),
                        kind: "single".to_string(),
                    })
                    .collect(),
            },
        )
    }

    fn write_log(dir: &Path, run_id: &str, events: &[WorkflowEventRecord]) {
        let lines: String = events
            .iter()
            .map(|event| serde_json::to_string(event).expect("an event") + "\n")
            .collect();
        fs::write(dir.join(format!("{run_id}.events.jsonl")), lines).expect("write a run's log");
    }

    /// The list is made of the runs' logs: each run's status and phases, the
    /// newest run first, and no more than asked for.
    #[test]
    fn the_list_reads_every_runs_log_newest_first() {
        let dir = temp_dir("list");
        let finished = WorkflowEventKind::Finished {
            status: "completed".to_string(),
        };
        let entered = WorkflowEventKind::PhaseEnter {
            id: "one".to_string(),
            round: 1,
        };
        write_log(&dir, "run-a", &[started("run-a", 0, &["one"]), record("run-a", 1, finished)]);
        write_log(&dir, "run-b", &[started("run-b", 10, &["one", "two"]), record("run-b", 11, entered)]);
        fs::write(dir.join("run-c.json"), "{}").expect("a resume cache is no log");

        let listed = list_runs(Some(&dir), 20);
        assert_eq!(listed["count"], 2);
        assert_eq!(listed["runs"][0]["run_id"], "run-b");
        assert_eq!(listed["runs"][0]["status"], "running/incomplete");
        assert_eq!(listed["runs"][0]["phase_count"], 2);
        assert_eq!(listed["runs"][0]["event_count"], 2);
        assert_eq!(listed["runs"][1]["status"], "completed");

        let limited = list_runs(Some(&dir), 1);
        assert_eq!(limited["count"], 1);
        assert_eq!(limited["runs"][0]["run_id"], "run-b");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn run_show_timeline_shape_and_bounded_tail() {
        let mut events = vec![
            started("run-show", 0, &["build"]),
            record(
                "run-show",
                1,
                WorkflowEventKind::PhaseEnter {
                    id: "build".to_string(),
                    round: 1,
                },
            ),
            record(
                "run-show",
                2,
                WorkflowEventKind::AgentsSpawned {
                    phase_id: "build".to_string(),
                    agent_ids: vec!["a1".to_string()],
                },
            ),
            record(
                "run-show",
                3,
                WorkflowEventKind::AgentDone {
                    phase_id: "build".to_string(),
                    agent_id: "a1".to_string(),
                    status: "completed".to_string(),
                },
            ),
            record(
                "run-show",
                4,
                WorkflowEventKind::FindingQueued {
                    phase_id: "build".to_string(),
                    finding_id: "f1".to_string(),
                },
            ),
            record(
                "run-show",
                5,
                WorkflowEventKind::PhaseDone {
                    id: "build".to_string(),
                    completed: 1,
                    failed: 0,
                    still_running: 0,
                    carried: 2,
                    retried: 3,
                    skipped: 4,
                },
            ),
            record(
                "run-show",
                6,
                WorkflowEventKind::Finished {
                    status: "completed".to_string(),
                },
            ),
        ];
        for seq in 7..130 {
            events.push(record("run-show", seq, WorkflowEventKind::SynthesizeEnter));
        }
        let shown = show_run("run-show", &events);
        assert_eq!(shown["status"], "completed");
        assert_eq!(shown["total_events"], 130);
        assert_eq!(shown["events"].as_array().unwrap().len(), RAW_TAIL_LIMIT);
        assert_eq!(shown["phases"][0]["done"]["completed"], 1);
        assert_eq!(shown["phases"][0]["done"]["carried"], 2);
        assert_eq!(shown["agents_by_phase"]["build"]["done"][0]["status"], "completed");
        assert_eq!(shown["findings"][0]["finding_id"], "f1");
    }

    #[test]
    fn empty_store_list_is_clean() {
        let dir = temp_dir("empty");
        let empty = json!({ "runs": [], "count": 0 });
        assert_eq!(list_runs(Some(&dir), 20), empty);
        assert_eq!(list_runs(None, 20), empty);
        let _ = fs::remove_dir_all(dir);
    }
}
