//! The log of a workflow run: one line for each step.
//!
//! The engine ([`super::engine`]) is a synchronous orchestrator: it spawns no
//! threads, awaits nothing, and gives its `WorkflowReport` only at the very
//! end. It tells a [`ProgressSink`] of every step on the way; the production
//! [`EventLogSink`] appends each as one JSON line to `<run_id>.events.jsonl`,
//! and the `WorkflowRuns` tool ([`super::inspector`]) reads a run back from
//! that file.
//!
//! [`ProgressSink::emit`] runs on the engine's own thread, so it must be cheap
//! and must not block: one append of a short line, no network and no lock. A
//! failed write is dropped; the log is advisory, never load-bearing.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::cache::{append_line, workflow_store_dir, write_atomic};

const EVENT_RETENTION_MARKER_FILE: &str = "_events.retention.stamp";

#[cfg(test)]
const WORKFLOW_RETENTION_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(not(test))]
const WORKFLOW_RETENTION_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

#[cfg(test)]
const MAX_WORKFLOW_EVENT_RUNS: usize = 3;
#[cfg(not(test))]
const MAX_WORKFLOW_EVENT_RUNS: usize = 256;

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// A phase known up-front (before any agent spawns), so a viewer can draw the
/// full tree immediately rather than discovering phases as they run.
pub(crate) struct PhaseSkeleton {
    pub id: String,
    /// `"fanout"` | `"over"` | `"single"` — derived from the phase source.
    pub kind: &'static str,
}

/// A topology event emitted at an engine boundary. Borrows from the engine's own
/// data (the engine is single-threaded, so borrows are sound); the sink copies
/// only what it persists.
#[derive(Clone, Copy)]
pub(crate) enum ProgressEvent<'a> {
    /// Emitted once at the start with the full phase skeleton.
    Started {
        name: &'a str,
        description: &'a str,
        /// `"phases"` | `"pipeline"`.
        mode: &'a str,
        phases: &'a [PhaseSkeleton],
    },
    /// A phase (or pipeline stage) began running its `round`-th round (1-based).
    PhaseEnter { id: &'a str, round: u32 },
    /// Agents were spawned for `phase_id`. Their ids join to the per-agent
    /// manifests, which hold name, tool, tokens and time of each.
    AgentsSpawned {
        phase_id: &'a str,
        agent_ids: &'a [String],
    },
    /// One agent reached a terminal completion while its phase barrier is
    /// still collecting — emitted in true completion order.
    AgentDone {
        phase_id: &'a str,
        agent_id: &'a str,
        /// `"completed"` | `"failed"` | `"stopped"` | `"still_running"`.
        status: &'a str,
    },
    /// A phase finished, with a terminal item-status tally.
    PhaseDone {
        id: &'a str,
        completed: usize,
        failed: usize,
        still_running: usize,
        carried: usize,
        retried: usize,
        skipped: usize,
    },
    FindingQueued {
        phase_id: &'a str,
        finding_id: &'a str,
    },
    ItemCarried {
        phase_id: &'a str,
        item_index: usize,
    },
    ItemInvalidated {
        phase_id: &'a str,
        item_index: usize,
        reason: &'a str,
    },
    SelectiveRetryStarted {
        phase_id: &'a str,
        finding_id: &'a str,
    },
    FindingBlocked {
        phase_id: &'a str,
        finding_id: &'a str,
        reason: &'a str,
    },
    /// A completed phase was replayed from the resume cache (no agents spawned).
    /// Surfaced explicitly so a reader shows "resumed" instead of an empty
    /// phase that reads as "nothing happened".
    PhaseResumed { id: &'a str },
    /// The synthesize agent began.
    SynthesizeEnter,
    /// The run reached a terminal state: `"completed"` | `"cancelled"` |
    /// `"budget_exhausted"`.
    Finished { status: &'a str },
}

/// The seam the engine emits through. Injected via `RunOptions::progress`;
/// `None` (the default) makes every emit a no-op, so offline tests and the
/// resume path pay nothing.
pub(crate) trait ProgressSink {
    fn emit(&self, event: ProgressEvent<'_>);
}

// ---------------------------------------------------------------------------
// The append-only event log
// ---------------------------------------------------------------------------

/// Event-log schema version. The reader tolerates unknown/missing fields
/// regardless (forward/backward compat).
const EVENT_SCHEMA: u32 = 1;

/// One persisted line of the append-only workflow event log. `run_id` + `seq`
/// give a total order within a process run; file (append) order is authoritative
/// across runs — a resume re-opens the same `run_id` and appends, restarting
/// `seq` at 0. Readers skip lines they cannot parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowEventRecord {
    pub schema: u32,
    pub run_id: String,
    pub seq: u64,
    pub ts_ms: u64,
    pub event: WorkflowEventKind,
}

/// The owned, serializable projection of a `ProgressEvent`. The borrowed
/// `ProgressEvent` stays the engine's hot-path currency; this is what lands on
/// disk so the timeline can be reconstructed without re-running the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowEventKind {
    Started {
        name: String,
        description: String,
        mode: String,
        phases: Vec<EventPhase>,
    },
    PhaseEnter {
        id: String,
        round: u32,
    },
    AgentsSpawned {
        phase_id: String,
        agent_ids: Vec<String>,
    },
    AgentDone {
        phase_id: String,
        agent_id: String,
        status: String,
    },
    PhaseDone {
        id: String,
        completed: usize,
        failed: usize,
        still_running: usize,
        #[serde(default)]
        carried: usize,
        #[serde(default)]
        retried: usize,
        #[serde(default)]
        skipped: usize,
    },
    FindingQueued {
        phase_id: String,
        finding_id: String,
    },
    ItemCarried {
        phase_id: String,
        item_index: usize,
    },
    ItemInvalidated {
        phase_id: String,
        item_index: usize,
        reason: String,
    },
    SelectiveRetryStarted {
        phase_id: String,
        finding_id: String,
    },
    FindingBlocked {
        phase_id: String,
        finding_id: String,
        reason: String,
    },
    PhaseResumed {
        id: String,
    },
    SynthesizeEnter,
    Finished {
        status: String,
    },
    /// Forward-compat catch-all: a `kind` written by a newer Zo that this
    /// reader doesn't know deserializes here instead of dropping the whole line,
    /// so the timeline keeps the event's slot (its `seq`/`run_id`/`ts_ms` survive
    /// at the record level). Never produced from a known `ProgressEvent`.
    #[serde(other)]
    Unknown,
}

/// A phase in the up-front skeleton, owned for persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPhase {
    pub id: String,
    pub kind: String,
}

impl WorkflowEventKind {
    fn from_event(event: ProgressEvent<'_>) -> Self {
        match event {
            ProgressEvent::Started {
                name,
                description,
                mode,
                phases,
            } => Self::Started {
                name: name.to_string(),
                description: description.to_string(),
                mode: mode.to_string(),
                phases: phases
                    .iter()
                    .map(|p| EventPhase {
                        id: p.id.clone(),
                        kind: p.kind.to_string(),
                    })
                    .collect(),
            },
            ProgressEvent::PhaseEnter { id, round } => Self::PhaseEnter {
                id: id.to_string(),
                round,
            },
            ProgressEvent::AgentsSpawned {
                phase_id,
                agent_ids,
            } => Self::AgentsSpawned {
                phase_id: phase_id.to_string(),
                agent_ids: agent_ids.to_vec(),
            },
            ProgressEvent::AgentDone {
                phase_id,
                agent_id,
                status,
            } => Self::AgentDone {
                phase_id: phase_id.to_string(),
                agent_id: agent_id.to_string(),
                status: status.to_string(),
            },
            ProgressEvent::PhaseDone {
                id,
                completed,
                failed,
                still_running,
                carried,
                retried,
                skipped,
            } => Self::PhaseDone {
                id: id.to_string(),
                completed,
                failed,
                still_running,
                carried,
                retried,
                skipped,
            },
            ProgressEvent::FindingQueued {
                phase_id,
                finding_id,
            } => Self::FindingQueued {
                phase_id: phase_id.to_string(),
                finding_id: finding_id.to_string(),
            },
            ProgressEvent::ItemCarried {
                phase_id,
                item_index,
            } => Self::ItemCarried {
                phase_id: phase_id.to_string(),
                item_index,
            },
            ProgressEvent::ItemInvalidated {
                phase_id,
                item_index,
                reason,
            } => Self::ItemInvalidated {
                phase_id: phase_id.to_string(),
                item_index,
                reason: reason.to_string(),
            },
            ProgressEvent::SelectiveRetryStarted {
                phase_id,
                finding_id,
            } => Self::SelectiveRetryStarted {
                phase_id: phase_id.to_string(),
                finding_id: finding_id.to_string(),
            },
            ProgressEvent::FindingBlocked {
                phase_id,
                finding_id,
                reason,
            } => Self::FindingBlocked {
                phase_id: phase_id.to_string(),
                finding_id: finding_id.to_string(),
                reason: reason.to_string(),
            },
            ProgressEvent::PhaseResumed { id } => Self::PhaseResumed { id: id.to_string() },
            ProgressEvent::SynthesizeEnter => Self::SynthesizeEnter,
            ProgressEvent::Finished { status } => Self::Finished {
                status: status.to_string(),
            },
        }
    }
}

/// Appends each [`ProgressEvent`] as one JSON line to `<run_id>.events.jsonl`.
/// A missing store directory disables writes, so a non-project cwd never
/// errors the run.
pub(crate) struct EventLogSink {
    run_id: String,
    seq: Cell<u64>,
    path: Option<PathBuf>,
    /// Retention is best-effort and only needs to run once per sink/run.
    retention_checked: Cell<bool>,
}

impl EventLogSink {
    pub(crate) fn new(run_id: String) -> Self {
        let path = event_log_path(&run_id);
        Self::with_path(run_id, path)
    }

    /// A sink on a log of its own place: a test drives the engine into a temp
    /// folder without touching the process-global `ZO_WORKFLOW_STORE`.
    pub(crate) fn with_path(run_id: String, path: Option<PathBuf>) -> Self {
        Self {
            run_id,
            seq: Cell::new(0),
            path,
            retention_checked: Cell::new(false),
        }
    }

    fn apply_retention(&self) {
        if self.retention_checked.replace(true) {
            return;
        }
        let Some(dir) = self.path.as_ref().and_then(|path| path.parent()) else {
            return;
        };
        let now = SystemTime::now();
        if event_retention_marker_is_fresh(dir, now) {
            return;
        }
        prune_jsonl_event_logs(dir, MAX_WORKFLOW_EVENT_RUNS);
        mark_event_retention_checked(dir, now);
    }
}

impl ProgressSink for EventLogSink {
    fn emit(&self, event: ProgressEvent<'_>) {
        let seq = self.seq.get();
        self.seq.set(seq.saturating_add(1));
        let record = WorkflowEventRecord {
            schema: EVENT_SCHEMA,
            run_id: self.run_id.clone(),
            seq,
            ts_ms: now_ms(),
            event: WorkflowEventKind::from_event(event),
        };
        if let Some(path) = self.path.as_ref() {
            if let Ok(line) = serde_json::to_string(&record) {
                let _ = append_line(path, &line);
            }
        }
        self.apply_retention();
    }
}

/// Path of the append-only event log for `run_id`, alongside the resume cache's
/// `<run_id>.json`. `None` when no store directory is resolvable.
fn event_log_path(run_id: &str) -> Option<PathBuf> {
    workflow_store_dir().map(|dir| dir.join(format!("{run_id}.events.jsonl")))
}

fn event_retention_marker_path(dir: &Path) -> PathBuf {
    dir.join(EVENT_RETENTION_MARKER_FILE)
}

fn event_retention_marker_is_fresh(dir: &Path, now: SystemTime) -> bool {
    let marker = event_retention_marker_path(dir);
    let Ok(modified) = fs::metadata(marker).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    matches!(
        now.duration_since(modified),
        Ok(age) if age < WORKFLOW_RETENTION_INTERVAL
    )
}

fn mark_event_retention_checked(dir: &Path, now: SystemTime) {
    let marker = event_retention_marker_path(dir);
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let _ = write_atomic(&marker, &format!("{seconds}\n"));
}

fn prune_jsonl_event_logs(dir: &Path, keep_runs: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let is_event_log = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".events.jsonl"));
            if !is_event_log {
                return None;
            }
            let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
            Some((modified, path))
        })
        .collect();
    if logs.len() <= keep_runs {
        return;
    }
    logs.sort_by(|(left_modified, left_path), (right_modified, right_path)| {
        right_modified
            .cmp(left_modified)
            .then_with(|| right_path.cmp(left_path))
    });
    for (_, path) in logs.into_iter().skip(keep_runs) {
        let _ = fs::remove_file(path);
    }
}

/// Reconstruct a run's ordered timeline from its append-only event log. Lines
/// that fail to parse are skipped (partial final write / forward-compat).
/// Returns events in file (append) order, which is chronological regardless of
/// per-process `seq` resets. Empty when the log is absent or unreadable.
#[must_use]
pub(crate) fn read_event_log(run_id: &str) -> Vec<WorkflowEventRecord> {
    event_log_path(run_id)
        .map(|path| read_event_log_at(&path))
        .unwrap_or_default()
}

pub(crate) fn read_event_log_at(path: &std::path::Path) -> Vec<WorkflowEventRecord> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<WorkflowEventRecord>(line).ok())
        .collect()
}

/// The run's authoritative terminal status, derived from its append-only event
/// log (the last `Finished` event wins). `None` while the run is still in
/// progress.
#[must_use]
pub(crate) fn event_log_terminal_status(records: &[WorkflowEventRecord]) -> Option<String> {
    records.iter().rev().find_map(|record| match &record.event {
        WorkflowEventKind::Finished { status } => Some(status.clone()),
        _ => None,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A per-test temp directory that never touches the project's `.zo/` or
    /// the process-global `ZO_WORKFLOW_STORE` (so it can't race other tests).
    fn unique_temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("zo-{tag}-{}-{n}", std::process::id()))
    }

    #[test]
    fn event_log_sink_appends_and_reads_back_in_order() {
        let dir = unique_temp_dir("events-roundtrip");
        let path = dir.join("run-x.events.jsonl");
        let sink = EventLogSink::with_path("run-x".to_string(), Some(path.clone()));
        let skel = [PhaseSkeleton {
            id: "read".to_string(),
            kind: "fanout",
        }];
        sink.emit(ProgressEvent::Started {
            name: "demo",
            description: "",
            mode: "phases",
            phases: &skel,
        });
        sink.emit(ProgressEvent::PhaseEnter {
            id: "read",
            round: 1,
        });
        sink.emit(ProgressEvent::AgentsSpawned {
            phase_id: "read",
            agent_ids: &["a0".to_string()],
        });
        sink.emit(ProgressEvent::PhaseDone {
            id: "read",
            completed: 1,
            failed: 0,
            still_running: 0,
            carried: 0,
            retried: 0,
            skipped: 0,
        });
        sink.emit(ProgressEvent::Finished {
            status: "completed",
        });

        let events = read_event_log_at(&path);
        assert_eq!(events.len(), 5, "every emitted event is one appended line");
        // run_id + seq give a total order; seq is monotonic from 0.
        assert_eq!(
            events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert!(events
            .iter()
            .all(|e| e.run_id == "run-x" && e.schema == EVENT_SCHEMA));
        match &events[0].event {
            WorkflowEventKind::Started { name, phases, .. } => {
                assert_eq!(name, "demo");
                assert_eq!(phases.len(), 1);
                assert_eq!(phases[0].id, "read");
                assert_eq!(phases[0].kind, "fanout");
            }
            other => panic!("expected started, got {other:?}"),
        }
        assert_eq!(
            events[4].event,
            WorkflowEventKind::Finished {
                status: "completed".to_string()
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_event_log_skips_malformed_lines() {
        let dir = unique_temp_dir("events-malformed");
        let path = dir.join("run-y.events.jsonl");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let valid = serde_json::to_string(&WorkflowEventRecord {
            schema: EVENT_SCHEMA,
            run_id: "run-y".to_string(),
            seq: 0,
            ts_ms: 1,
            event: WorkflowEventKind::SynthesizeEnter,
        })
        .expect("serialize record");
        // valid line, then garbage, then a truncated partial final write.
        std::fs::write(&path, format!("{valid}\nnot json\n{{\"partial\":")).expect("seed log");

        let events = read_event_log_at(&path);
        assert_eq!(events.len(), 1, "malformed lines are skipped, not fatal");
        assert_eq!(events[0].event, WorkflowEventKind::SynthesizeEnter);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_event_log_absent_is_empty() {
        let dir = unique_temp_dir("events-absent");
        let path = dir.join("never-written.events.jsonl");
        assert!(read_event_log_at(&path).is_empty());
    }

    #[test]
    fn prune_jsonl_event_logs_keeps_latest_files() {
        let dir = unique_temp_dir("events-retention");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        for run in 0..5 {
            std::fs::write(dir.join(format!("run-{run}.events.jsonl")), "{}\n")
                .expect("write event log");
        }
        std::fs::write(dir.join("notes.txt"), "keep me").expect("write unrelated file");

        prune_jsonl_event_logs(&dir, 3);

        let mut remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".events.jsonl"))
            .collect();
        remaining.sort();
        assert_eq!(
            remaining,
            vec![
                "run-2.events.jsonl".to_string(),
                "run-3.events.jsonl".to_string(),
                "run-4.events.jsonl".to_string(),
            ]
        );
        assert!(dir.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn event_log_retention_writes_marker_after_prune() {
        let dir = unique_temp_dir("events-retention-marker-write");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        for run in 0..5 {
            std::fs::write(dir.join(format!("run-{run}.events.jsonl")), "{}\n")
                .expect("write event log");
        }
        let sink = EventLogSink::with_path(
            "run-current".to_string(),
            Some(dir.join("run-current.events.jsonl")),
        );

        sink.apply_retention();

        let event_log_count = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".events.jsonl"))
            })
            .count();
        assert_eq!(event_log_count, MAX_WORKFLOW_EVENT_RUNS);
        assert!(event_retention_marker_path(&dir).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn event_log_retention_marker_skips_recent_directory_scan() {
        let dir = unique_temp_dir("events-retention-marker-skip");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        for run in 0..5 {
            std::fs::write(dir.join(format!("run-{run}.events.jsonl")), "{}\n")
                .expect("write event log");
        }
        mark_event_retention_checked(&dir, SystemTime::now());
        let sink = EventLogSink::with_path(
            "run-current".to_string(),
            Some(dir.join("run-current.events.jsonl")),
        );

        sink.apply_retention();

        let event_log_count = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".events.jsonl"))
            })
            .count();
        assert_eq!(
            event_log_count, 5,
            "fresh marker should throttle the retention directory scan"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// How long a tool output is kept is not a workflow's to decide. Until
    /// 2026-12-23 the first step of each run deleted every saved output but the
    /// newest of a table that only its own clean-up read, whatever their age.
    #[test]
    fn a_workflow_run_leaves_the_saved_tool_outputs_alone() {
        let held = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = unique_temp_dir("events-and-outputs");
        let outputs = dir.join("outputs");
        let _runs = crate::tests::Var::set(&held, "ZO_WORKFLOW_STORE", dir.join("runs"));
        let _outputs = crate::tests::Var::set(&held, crate::ARTIFACT_STORE_ENV, &outputs);

        EventLogSink::new("first".to_string()).emit(ProgressEvent::SynthesizeEnter);
        let saved: Vec<_> = (0..20)
            .map(|output| {
                crate::artifacts::store_transformed(None, &format!("output {output}"), false, true)
                    .expect("a cut output is saved")
            })
            .collect();
        EventLogSink::new("second".to_string()).emit(ProgressEvent::SynthesizeEnter);

        assert!(saved.iter().all(|output| crate::artifacts::read_artifact(&output.sha256).is_some()), "every saved output is still there");
        assert_eq!(read_event_log("second").len(), 1, "and the run has its log");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_event_log_degrades_unknown_event_kind() {
        let dir = unique_temp_dir("events-forward-compat");
        let path = dir.join("run-z.events.jsonl");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        // A record from a hypothetical newer Zo: valid record shape, an event
        // `kind` this reader has never seen, plus an extra unknown field.
        let future = concat!(
            r#"{"schema":2,"run_id":"run-z","seq":0,"ts_ms":7,"#,
            r#""event":{"kind":"approval_requested","actor":"alice"}}"#
        );
        let known = serde_json::to_string(&WorkflowEventRecord {
            schema: EVENT_SCHEMA,
            run_id: "run-z".to_string(),
            seq: 1,
            ts_ms: 8,
            event: WorkflowEventKind::SynthesizeEnter,
        })
        .expect("serialize record");
        std::fs::write(&path, format!("{future}\n{known}")).expect("seed log");

        let events = read_event_log_at(&path);
        // The unknown-kind line is kept (its slot/seq/run_id survive), not dropped.
        assert_eq!(events.len(), 2, "unknown event kinds degrade, not vanish");
        assert_eq!(events[0].seq, 0);
        assert_eq!(events[0].run_id, "run-z");
        assert_eq!(events[0].event, WorkflowEventKind::Unknown);
        assert_eq!(events[1].event, WorkflowEventKind::SynthesizeEnter);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn event_log_terminal_status_reflects_finished_event() {
        let rec = |seq, event| WorkflowEventRecord {
            schema: EVENT_SCHEMA,
            run_id: "r".to_string(),
            seq,
            ts_ms: seq + 1,
            event,
        };
        // No Finished event yet → the run is still in progress.
        let running = vec![rec(
            0,
            WorkflowEventKind::PhaseEnter {
                id: "p".to_string(),
                round: 1,
            },
        )];
        assert_eq!(event_log_terminal_status(&running), None);

        // A Finished event is authoritative for the terminal status...
        let mut done = running.clone();
        done.push(rec(
            1,
            WorkflowEventKind::Finished {
                status: "completed".to_string(),
            },
        ));
        assert_eq!(
            event_log_terminal_status(&done).as_deref(),
            Some("completed")
        );

        // ...including a non-completed terminal state.
        let cancelled = vec![rec(
            0,
            WorkflowEventKind::Finished {
                status: "cancelled".to_string(),
            },
        )];
        assert_eq!(
            event_log_terminal_status(&cancelled).as_deref(),
            Some("cancelled")
        );
    }
}
