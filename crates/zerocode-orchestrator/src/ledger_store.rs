//! The ledger as tables — one typed row per semantic row.
//!
//! Schema four kept a whole ledger as one opaque blob under a
//! `CHECK (length(ledger_bytes) <= 16777216)`, which made the largest thing a
//! person could keep a property of the ENVELOPE rather than of the thing
//! kept: a single 20 MiB answer could not be stored at all, however healthy
//! the ledger holding it was. Tables have no such ceiling, and a row that is
//! wrong is a row the database can refuse before anything reads it.
//!
//! Two rules run through the whole file.
//!
//! **Order is meaning, so order is a column.** `next_dispatch` takes the FIRST
//! ready task and `Inbox::pending` is a queue — a store that handed the rows
//! back in whatever order the pages happened to sit in would be handing back a
//! DIFFERENT ledger that holds the same facts. Every row carries an `ordinal`
//! and every read is `ORDER BY ordinal`, children included. An ordinal orders
//! and does not count: a run's rows sit above its place among the runs
//! (`Layout::ByRun`, t-82988), so a letter added to one run moves no row of
//! another, and a write puts down only the rows that changed.
//!
//! **The database is the earlier net, not the authority.** Shapes it can know
//! — a count that cannot be negative, a boolean that is not 0 or 1, a child
//! with no parent, columns that must be present together — it refuses here,
//! where a file is opened. What it does NOT state is any enum's spelling: a
//! `CHECK (status IN (...))` is the same list of words the Rust enum already
//! holds, and a list kept in two places drifts the day somebody adds a variant
//! — the new one would be refused by the database with no explanation. Words
//! are read back through the type that defines them, and a word this window
//! does not know is refused there. Everything that needs to see the whole
//! ledger at once stays in `validate_loaded`, which runs after this and has
//! the last word.

use std::borrow::Cow;

use rusqlite::{Connection, OptionalExtension, params};
use sha2_11::{Digest, Sha256};
use zerocode_core::orchestration::room::RoomMark;
use zerocode_core::orchestration::{
    AckedRow, AttachmentRow, Auto, BoundRow, CHECK_RENDERER, CheckV1, Closure, CoordinatorSeat,
    Delivery, DispatchRow, FoldedMail, GateRow, HandoverPolicy, InboxRow, LedgerProjectionV1,
    MarkedExport, MessageRow, Pinned, ResultAuthor, RunProject, RunRow, RunShare, RunSummary,
    ServedAnswer, ServedRow, Share, TaskRow, Text, VerbTally, WorkerRow,
};

use crate::effect_journal::{EffectJournalError, from_sql_u64, to_sql_u64};

const LEDGER_TABLE_COUNT: usize = 18;
const TABLE_DIGEST_BYTES: usize = 32;

/// The format written before digest rows carried an explicit generation:
/// each table hashed as one JSON document. No longer written, still read —
/// a witness of this generation is checked before it is replaced.
const TABLE_DIGEST_FORMAT_GENERATION_V1: u32 = 1;

/// A digest per row, of the row's JSON with its children; per run, of its
/// rows'; per table, of its runs' (t-82988). A write digests the rows that
/// moved, where generation one serialized every table a write touched — the
/// whole 44 MB ledger on the person's machine, for one letter.
const TABLE_DIGEST_FORMAT_GENERATION_V2: u32 = 2;

/// The exact serializer and manual row encodings the table digests consume.
///
/// Bump this when that byte format deliberately changes. The canonical
/// populated-fixture test pins the generation and fingerprint together, so a
/// Serde rename or field-shape change cannot silently turn valid persisted
/// metadata into corruption.
const TABLE_DIGEST_FORMAT_GENERATION: u32 = TABLE_DIGEST_FORMAT_GENERATION_V2;

/// Every table a v5 ledger lives in.
///
/// `ledger_id` repeats on every row so one database can hold more than one
/// ledger, and every table cascades from the head: a ledger that is deleted
/// leaves nothing of itself behind. Children are keyed by their parent's
/// `ordinal` rather than by its business key, because a served receipt's
/// caller is optional and a key that can be absent is not a key.
pub const LEDGER_TABLES_SQL: &str = "
    CREATE TABLE IF NOT EXISTS orchestration_ledger_heads (
        ledger_id TEXT PRIMARY KEY NOT NULL
            CHECK (length(ledger_id) BETWEEN 1 AND 512),
        revision INTEGER NOT NULL CHECK (revision >= 0),
        next_id INTEGER NOT NULL CHECK (next_id >= 0),
        bytes_held INTEGER NOT NULL CHECK (bytes_held >= 0),
        legacy_digest TEXT CHECK (
            legacy_digest IS NULL OR length(legacy_digest) = 64
        ),
        updated_at_ms INTEGER NOT NULL CHECK (updated_at_ms >= 0),
        retention_days INTEGER NOT NULL DEFAULT 30 CHECK (retention_days > 0),
        swept_at_ms INTEGER NOT NULL DEFAULT 0 CHECK (swept_at_ms >= 0),
        table_digest_format_generation INTEGER CHECK (
            table_digest_format_generation >= 0
        ),
        table_digest_root BLOB CHECK (
            table_digest_root IS NULL OR length(table_digest_root) = 32
        ),
        verb_tallies TEXT
    );
    CREATE TABLE IF NOT EXISTS ledger_runs (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        id TEXT NOT NULL,
        name TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        summary TEXT,
        coordinator TEXT,
        handover TEXT,
        project TEXT,
        folded TEXT,
        room TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_run_autos (
        ledger_id TEXT NOT NULL,
        run_ordinal INTEGER NOT NULL CHECK (run_ordinal >= 0),
        max INTEGER NOT NULL CHECK (max >= 0),
        agent TEXT NOT NULL,
        team TEXT NOT NULL,
        pane TEXT NOT NULL,
        armed_ms INTEGER NOT NULL,
        PRIMARY KEY (ledger_id, run_ordinal),
        FOREIGN KEY (ledger_id, run_ordinal) REFERENCES ledger_runs(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_tasks (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        id TEXT NOT NULL,
        spec TEXT NOT NULL,
        title TEXT NOT NULL,
        parent TEXT,
        status TEXT NOT NULL,
        result TEXT NOT NULL,
        failures INTEGER NOT NULL CHECK (failures >= 0),
        created_ms INTEGER NOT NULL,
        result_author TEXT,
        closed TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_task_deps (
        ledger_id TEXT NOT NULL,
        task_ordinal INTEGER NOT NULL CHECK (task_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        dep TEXT NOT NULL,
        PRIMARY KEY (ledger_id, task_ordinal, ordinal),
        FOREIGN KEY (ledger_id, task_ordinal) REFERENCES ledger_tasks(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_gates (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        id TEXT NOT NULL,
        task TEXT NOT NULL,
        question TEXT NOT NULL,
        status TEXT NOT NULL,
        resolution TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        resolved_ms INTEGER,
        held_for TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_gate_options (
        ledger_id TEXT NOT NULL,
        gate_ordinal INTEGER NOT NULL CHECK (gate_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        choice TEXT NOT NULL,
        PRIMARY KEY (ledger_id, gate_ordinal, ordinal),
        FOREIGN KEY (ledger_id, gate_ordinal) REFERENCES ledger_gates(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_attachments (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        dispatch TEXT NOT NULL,
        home TEXT NOT NULL,
        worker TEXT NOT NULL,
        state TEXT NOT NULL,
        to_home TEXT NOT NULL,
        acked_seq INTEGER NOT NULL,
        imported_seq INTEGER NOT NULL,
        created_ms INTEGER NOT NULL,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, home, dispatch),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_dispatches (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        id TEXT NOT NULL,
        task TEXT NOT NULL,
        worker TEXT NOT NULL,
        started_ms INTEGER NOT NULL,
        ended_ms INTEGER,
        succeeded INTEGER CHECK (succeeded IS NULL OR succeeded IN (0, 1)),
        retry_of TEXT,
        remote TEXT,
        source TEXT,
        session_history TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_workers (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        id TEXT NOT NULL,
        team TEXT NOT NULL,
        agent TEXT NOT NULL,
        pane TEXT NOT NULL,
        state TEXT NOT NULL,
        started_ms INTEGER NOT NULL,
        dispatch TEXT,
        model TEXT,
        effort TEXT,
        session TEXT,
        ready_by_ms INTEGER,
        hook_unreachable_since_ms INTEGER,
        pane_missing_since_ms INTEGER,
        taken_over INTEGER NOT NULL DEFAULT 0 CHECK (taken_over IN (0, 1)),
        checkout TEXT,
        quiet_at INTEGER,
        archive TEXT,
        started_by TEXT,
        adopted_by INTEGER,
        on_quota_wall TEXT,
        quota_wait INTEGER NOT NULL DEFAULT 0 CHECK (quota_wait IN (0, 1)),
        exit_unconfirmed TEXT,
        in_worktree INTEGER NOT NULL DEFAULT 0 CHECK (in_worktree IN (0, 1)),
        written_superseded TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_messages (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        id TEXT NOT NULL,
        sender TEXT NOT NULL,
        recipient TEXT NOT NULL,
        kind TEXT NOT NULL,
        body TEXT NOT NULL,
        subject TEXT NOT NULL DEFAULT '',
        priority TEXT NOT NULL DEFAULT 'normal',
        payload TEXT NOT NULL DEFAULT '',
        thread TEXT,
        task TEXT,
        dispatch TEXT,
        author_seat TEXT,
        from_run TEXT,
        room TEXT,
        created_ms INTEGER NOT NULL,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, id),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_inboxes (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        address TEXT NOT NULL,
        open_delivery TEXT,
        open_holder TEXT,
        open_opened_ms INTEGER,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, run, address),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_inbox_pending (
        ledger_id TEXT NOT NULL,
        inbox_ordinal INTEGER NOT NULL CHECK (inbox_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        message TEXT NOT NULL,
        PRIMARY KEY (ledger_id, inbox_ordinal, ordinal),
        FOREIGN KEY (ledger_id, inbox_ordinal) REFERENCES ledger_inboxes(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_inbox_open_messages (
        ledger_id TEXT NOT NULL,
        inbox_ordinal INTEGER NOT NULL CHECK (inbox_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        message TEXT NOT NULL,
        PRIMARY KEY (ledger_id, inbox_ordinal, ordinal),
        FOREIGN KEY (ledger_id, inbox_ordinal) REFERENCES ledger_inboxes(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_bound (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        caller TEXT NOT NULL,
        run TEXT NOT NULL,
        PRIMARY KEY (ledger_id, ordinal),
        UNIQUE (ledger_id, caller),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_served (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        caller TEXT,
        request TEXT NOT NULL,
        fingerprint TEXT,
        renderer TEXT,
        inline TEXT,
        check_run TEXT,
        check_address TEXT,
        check_delivery TEXT,
        filed_ms INTEGER,
        expired INTEGER NOT NULL DEFAULT 0 CHECK (expired IN (0, 1)),
        verb TEXT,
        PRIMARY KEY (ledger_id, ordinal),
        CHECK ((renderer IS NULL) = (inline IS NOT NULL)),
        CHECK ((renderer IS NULL) = (check_run IS NULL)),
        CHECK ((renderer IS NULL) = (check_address IS NULL)),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_served_messages (
        ledger_id TEXT NOT NULL,
        served_ordinal INTEGER NOT NULL CHECK (served_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        message TEXT NOT NULL,
        PRIMARY KEY (ledger_id, served_ordinal, ordinal),
        FOREIGN KEY (ledger_id, served_ordinal) REFERENCES ledger_served(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_served_digests (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        digest BLOB NOT NULL CHECK (length(digest) = 32),
        PRIMARY KEY (ledger_id, ordinal),
        FOREIGN KEY (ledger_id, ordinal) REFERENCES ledger_served(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_acked (
        ledger_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        run TEXT NOT NULL,
        address TEXT NOT NULL,
        delivery TEXT NOT NULL,
        holds_messages INTEGER NOT NULL CHECK (holds_messages IN (0, 1)),
        seq INTEGER NOT NULL CHECK (seq >= 0),
        current INTEGER NOT NULL CHECK (current IN (0, 1)),
        PRIMARY KEY (ledger_id, ordinal),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_acked_messages (
        ledger_id TEXT NOT NULL,
        acked_ordinal INTEGER NOT NULL CHECK (acked_ordinal >= 0),
        ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
        message TEXT NOT NULL,
        PRIMARY KEY (ledger_id, acked_ordinal, ordinal),
        FOREIGN KEY (ledger_id, acked_ordinal) REFERENCES ledger_acked(ledger_id, ordinal)
            ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS ledger_table_digests (
        ledger_id TEXT NOT NULL,
        table_name TEXT NOT NULL,
        format_generation INTEGER NOT NULL CHECK (format_generation >= 0),
        digest BLOB NOT NULL CHECK (length(digest) = 32),
        PRIMARY KEY (ledger_id, table_name),
        FOREIGN KEY (ledger_id) REFERENCES orchestration_ledger_heads(ledger_id)
            ON DELETE CASCADE
    );
";

/// Add one ledger column when the current-schema store predates it.
fn ensure_ledger_column(
    connection: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<bool, EffectJournalError> {
    let held: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
            params![table, column],
            |row| row.get(0),
        )
        .map_err(|_| EffectJournalError::Database)?;
    if held != 0 {
        return Ok(false);
    }
    connection
        .execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {declaration};"
        ))
        .map_err(|_| EffectJournalError::Database)?;
    Ok(true)
}

/// Columns the ledger DDL has grown since a store may have been written.
///
/// The tables themselves replay through `IF NOT EXISTS`; a COLUMN needs this
/// second walk, because SQLite has no `ADD COLUMN IF NOT EXISTS`. Every entry
/// here is additive with a default, so an old row reads back exactly as it
/// was written — the SQL twin of a `#[serde(default)]` field, and the same
/// promise: a current-version store never needs a version bump for one of
/// these to begin arriving. The affected semantic table's old digest is
/// removed in the same transaction: its prior serializer did not include the
/// new field, while every unaffected table remains an integrity witness. The
/// aggregate root is invalidated too because it commits to every table digest.
pub fn ensure_ledger_columns(connection: &Connection) -> Result<(), EffectJournalError> {
    const GROWN: &[(&str, &str, &str)] = &[
        ("ledger_messages", "subject", "TEXT NOT NULL DEFAULT ''"),
        (
            "ledger_messages",
            "priority",
            "TEXT NOT NULL DEFAULT 'normal'",
        ),
        ("ledger_messages", "payload", "TEXT NOT NULL DEFAULT ''"),
        // Nullable with no default: a row written before seats were recorded
        // has no author to name, and `NULL` says exactly that. It reads back
        // as "nobody knows", which is how those rows already behaved.
        ("ledger_messages", "author_seat", "TEXT"),
        /* The run a pane-signed letter was written from (t-98182 L6): NULL
         * for every row written before it, which reads the chairs back as
         * those rows always did. */
        ("ledger_messages", "from_run", "TEXT"),
        /* The room a letter was written in (2026-11-12): NULL for every row
         * written before rooms existed — no letter of a room. */
        ("ledger_messages", "room", "TEXT"),
        /* Who wrote a task's result, as one JSON document like the seat —
         * and NULL for every row written before authorship was recorded,
         * which the review reads as a claim by nobody known (t-6815). */
        ("ledger_tasks", "result_author", "TEXT"),
        /* Why a task is closed, as one JSON document — NULL for every task
         * not closed, and for every row written before closings existed. */
        ("ledger_tasks", "closed", "TEXT"),
        ("ledger_dispatches", "retry_of", "TEXT"),
        ("ledger_workers", "model", "TEXT"),
        ("ledger_workers", "effort", "TEXT"),
        ("ledger_workers", "session", "TEXT"),
        ("ledger_workers", "ready_by_ms", "INTEGER"),
        ("ledger_workers", "hook_unreachable_since_ms", "INTEGER"),
        ("ledger_workers", "pane_missing_since_ms", "INTEGER"),
        ("ledger_gates", "held_for", "TEXT"),
        (
            "ledger_workers",
            "taken_over",
            "INTEGER NOT NULL DEFAULT 0 CHECK (taken_over IN (0, 1))",
        ),
        ("ledger_workers", "checkout", "TEXT"),
        /* Lineage, arriving the same additive way: a row written before a
         * worker's summoner was recorded has no honest parent to invent, and
         * NULL says exactly that. */
        ("ledger_workers", "started_by", "TEXT"),
        /* Which coordinator generation adopted an orphan. NULL for a worker
         * still under its summoner, and for every row written before seats
         * existed (t-2512). */
        ("ledger_workers", "adopted_by", "INTEGER"),
        ("ledger_dispatches", "remote", "TEXT"),
        ("ledger_dispatches", "source", "TEXT"),
        ("ledger_dispatches", "session_history", "TEXT"),
        /* Who holds the open batch, and since when. Additive with NULL for
         * both, because a lease written before they were recorded has no
         * honest holder to invent — and `Ledger::deliver` reads that NULL as
         * "nobody wrote it down", which is what lets the next caller adopt it
         * rather than be treated as a stranger. */
        ("ledger_inboxes", "open_holder", "TEXT"),
        ("ledger_inboxes", "open_opened_ms", "INTEGER"),
        /* Retention, arriving the way every column above did: additive, with
         * a default that reads an old row back exactly as it was written. A
         * head with no policy column had no sweep either, so thirty days is
         * not a guess about what that window wanted — it is the first policy
         * it will ever have had. */
        (
            "orchestration_ledger_heads",
            "retention_days",
            "INTEGER NOT NULL DEFAULT 30 CHECK (retention_days > 0)",
        ),
        (
            "orchestration_ledger_heads",
            "swept_at_ms",
            "INTEGER NOT NULL DEFAULT 0 CHECK (swept_at_ms >= 0)",
        ),
        ("ledger_runs", "summary", "TEXT"),
        /* The coordinator seat, as one JSON document — the same shape the
         * summary takes, for the same reason: a seat is one fact with five
         * parts that are read and written together, and a store written
         * before seats existed reads back a run with none (t-2512). */
        ("ledger_runs", "coordinator", "TEXT"),
        ("ledger_served", "filed_ms", "INTEGER"),
        /* The handover standing order and a summons' own alternative, each
         * one JSON document like the seat — one fact whose parts are read
         * and written together — and NULL for every row written before the
         * wall was witnessed (t-3059). */
        ("ledger_runs", "handover", "TEXT"),
        ("ledger_workers", "on_quota_wall", "TEXT"),
        /* A summons' own `wait` beside its alternative (t-6427): a flag like
         * `taken_over`, and false for every row written before the word. */
        (
            "ledger_workers",
            "quota_wait",
            "INTEGER NOT NULL DEFAULT 0 CHECK (quota_wait IN (0, 1))",
        ),
        (
            "ledger_served",
            "expired",
            "INTEGER NOT NULL DEFAULT 0 CHECK (expired IN (0, 1))",
        ),
        /* The verb a receipt answered (t-6742): one word of the verb table,
         * NULL for every row written before it was kept — unknown, never
         * inferred from the answer. */
        ("ledger_served", "verb", "TEXT"),
        /* How often each verb was asked, by day (t-6742): one JSON document
         * on the head, like a run's seat — a small bounded table read and
         * written whole, NULL on a head written before it was counted. */
        ("orchestration_ledger_heads", "verb_tallies", "TEXT"),
        /* The program a switch's close has not seen leave (t-7538): one
         * JSON document like the summons' alternative, NULL for every row
         * written before it — a worker nobody holds. */
        ("ledger_workers", "exit_unconfirmed", "TEXT"),
        /* The project a run belongs to (t-65286), one JSON document like the
         * seat — a root, how it was learned, when and from which seat, read
         * and written together — and NULL for every run written before
         * projects were recorded, which the window infers one for. */
        ("ledger_runs", "project", "TEXT"),
        /* The letters a sweep folded out of a run still working (t-81273):
         * one JSON document of counts and stamps like the summary, NULL for
         * every run that never folded any. */
        ("ledger_runs", "folded", "TEXT"),
        /* A project's room (2026-11-12): absent from every run written before
         * rooms existed, which reads back as an ordinary run. */
        ("ledger_runs", "room", "TEXT"),
        /* Whether a worker's checkout is its own tree (t-78914): a flag like
         * `taken_over`, and false for every row written before it — a
         * checkout nobody said was the worker's own is not counted as one. */
        (
            "ledger_workers",
            "in_worktree",
            "INTEGER NOT NULL DEFAULT 0 CHECK (in_worktree IN (0, 1))",
        ),
        /* The release a person's settings row named when the catalog had
         * superseded it and the summons ran its live successor (t-125871):
         * NULL for other launches. It is advisory metadata outside the
         * existing integrity formats so older readers can open the store. */
        ("ledger_workers", "written_superseded", "TEXT"),
    ];
    /* Unversioned digest rows were written by format generation one. Derive
     * the migration default from the format's single named constant so the
     * SQL adoption rule cannot drift away from the writer. A fresh digest
     * table needs no default because every writer supplies the generation. */
    const FORMAT_GENERATION_COLUMN: &str = "format_generation";
    let declaration = format!(
        "INTEGER NOT NULL DEFAULT {} CHECK ({FORMAT_GENERATION_COLUMN} >= 0)",
        TABLE_DIGEST_FORMAT_GENERATION_V1
    );
    ensure_ledger_column(
        connection,
        "ledger_table_digests",
        FORMAT_GENERATION_COLUMN,
        &declaration,
    )?;

    /* The head's independently stored root survives loss of the digest table
     * itself. These nullable columns adopt an existing head only after its
     * surviving per-table witnesses pass the open-time verification below. */
    const HEAD_FORMAT_GENERATION_COLUMN: &str = "table_digest_format_generation";
    let declaration = format!("INTEGER CHECK ({HEAD_FORMAT_GENERATION_COLUMN} >= 0)");
    ensure_ledger_column(
        connection,
        "orchestration_ledger_heads",
        HEAD_FORMAT_GENERATION_COLUMN,
        &declaration,
    )?;
    const HEAD_ROOT_COLUMN: &str = "table_digest_root";
    let declaration = format!(
        "BLOB CHECK ({HEAD_ROOT_COLUMN} IS NULL OR length({HEAD_ROOT_COLUMN}) = \
         {TABLE_DIGEST_BYTES})"
    );
    ensure_ledger_column(
        connection,
        "orchestration_ledger_heads",
        HEAD_ROOT_COLUMN,
        &declaration,
    )?;

    for (table, column, declaration) in GROWN {
        if ensure_ledger_column(connection, table, column, declaration)?
            && let Some(table) = LedgerTable::from_name(table)
        {
            connection
                .execute(
                    "DELETE FROM ledger_table_digests WHERE table_name = ?1",
                    [table.name()],
                )
                .map_err(|_| EffectJournalError::Database)?;
            connection
                .execute(
                    "UPDATE orchestration_ledger_heads SET
                        table_digest_format_generation = NULL,
                        table_digest_root = NULL",
                    [],
                )
                .map_err(|_| EffectJournalError::Database)?;
        }
    }
    Ok(())
}

/// What ledger writes cost, counted where the work is done (t-82988).
///
/// Rows and bytes serialized for the table digests, rows the tables took,
/// and the time each part held the write — kept twice: for the whole process
/// ([`write_work`], which a measurement run alone reads) and for the thread
/// that wrote ([`write_work_here`], which a test reads while other tests
/// write beside it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteWork {
    pub writes: u64,
    pub rows_digested: u64,
    pub bytes_digested: u64,
    pub rows_written: u64,
    pub digest_ns: u64,
    pub rows_ns: u64,
}

impl WriteWork {
    const ZERO: Self = Self {
        writes: 0,
        rows_digested: 0,
        bytes_digested: 0,
        rows_written: 0,
        digest_ns: 0,
        rows_ns: 0,
    };

    /// What was counted after `earlier` was read.
    #[must_use]
    pub const fn since(self, earlier: Self) -> Self {
        Self {
            writes: self.writes.saturating_sub(earlier.writes),
            rows_digested: self.rows_digested.saturating_sub(earlier.rows_digested),
            bytes_digested: self.bytes_digested.saturating_sub(earlier.bytes_digested),
            rows_written: self.rows_written.saturating_sub(earlier.rows_written),
            digest_ns: self.digest_ns.saturating_sub(earlier.digest_ns),
            rows_ns: self.rows_ns.saturating_sub(earlier.rows_ns),
        }
    }

    /// Both counts together.
    #[must_use]
    pub const fn plus(self, more: Self) -> Self {
        Self {
            writes: self.writes.saturating_add(more.writes),
            rows_digested: self.rows_digested.saturating_add(more.rows_digested),
            bytes_digested: self.bytes_digested.saturating_add(more.bytes_digested),
            rows_written: self.rows_written.saturating_add(more.rows_written),
            digest_ns: self.digest_ns.saturating_add(more.digest_ns),
            rows_ns: self.rows_ns.saturating_add(more.rows_ns),
        }
    }
}

static PROCESS_WORK: std::sync::Mutex<WriteWork> = std::sync::Mutex::new(WriteWork::ZERO);

thread_local! {
    static THREAD_WORK: std::cell::Cell<WriteWork> = const { std::cell::Cell::new(WriteWork::ZERO) };
}

fn count_work(more: WriteWork) {
    THREAD_WORK.with(|held| held.set(held.get().plus(more)));
    if let Ok(mut held) = PROCESS_WORK.lock() {
        *held = held.plus(more);
    }
}

/// Everything this process's ledger writes have cost so far.
#[must_use]
pub fn write_work() -> WriteWork {
    PROCESS_WORK
        .lock()
        .map_or_else(|_| WriteWork::default(), |held| *held)
}

/// What the ledger writes made on this thread have cost so far.
#[must_use]
pub fn write_work_here() -> WriteWork {
    THREAD_WORK.with(std::cell::Cell::get)
}

fn nanos_since(at: std::time::Instant) -> u64 {
    u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// The rows one write puts down: a bare projection, or an export that says
/// how each run's rows last changed ([`MarkedExport`], t-82988).
#[derive(Clone, Copy)]
pub enum LedgerRows<'a> {
    Bare(&'a LedgerProjectionV1),
    Marked(&'a MarkedExport),
}

impl<'a> LedgerRows<'a> {
    #[must_use]
    pub const fn projection(self) -> &'a LedgerProjectionV1 {
        match self {
            Self::Bare(projection) => projection,
            Self::Marked(export) => export.projection(),
        }
    }

    fn marks(self) -> Option<Marks<'a>> {
        match self {
            Self::Bare(_) => None,
            Self::Marked(export) => Some(Marks {
                runs: export.runs(),
                served: export.served(),
            }),
        }
    }
}

impl<'a> From<&'a LedgerProjectionV1> for LedgerRows<'a> {
    fn from(projection: &'a LedgerProjectionV1) -> Self {
        Self::Bare(projection)
    }
}

impl<'a> From<&'a MarkedExport> for LedgerRows<'a> {
    fn from(export: &'a MarkedExport) -> Self {
        Self::Marked(export)
    }
}

/// A ledger as it was found, and which revision it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub revision: u64,
    pub projection: LedgerProjectionV1,
    /// The head's own clock. Writes refuse to move it backwards, so a reader
    /// that will WRITE later must seed its clamp from this — a stamp seeded
    /// from zero re-refuses every mutation after the wall clock steps back.
    pub updated_at_ms: i64,
    /// Whether the head's derived byte count agrees with the rows.
    ///
    /// Ordinary readers require this to be true. Runtime boot may inspect a
    /// false value only long enough to validate and canonically rewrite a
    /// repairable legacy ledger.
    pub bytes_match: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredLedgerHead {
    revision: i64,
    next_id: i64,
    bytes: i64,
    updated_at_ms: i64,
    retention_days: i64,
    swept_at_ms: i64,
    verb_tallies: Option<String>,
}

/// How much prose a ledger is carrying, in bytes.
///
/// Kept on the head row rather than recomputed on demand: the number is wanted
/// to decide whether a mutation FITS, and a bound you have to walk the whole
/// ledger to learn is a bound that costs what it is protecting. Reads
/// recompute it once and refuse a head that disagrees — the stored number is a
/// convenience, never a second source of truth.
/// The strings a named alternative holds — counted for the seat's reason.
fn pinned_bytes(pinned: &Pinned) -> u64 {
    let plain = |held: &Option<String>| held.as_ref().map_or(0, |one| one.len() as u64);
    pinned.agent.len() as u64 + plain(&pinned.model) + plain(&pinned.effort)
}

/// The head's verb tallies as the one JSON document the column holds —
/// NULL when nothing has been counted, so a head that never counted reads
/// back exactly as it was written.
fn verb_tallies_column(
    projection: &LedgerProjectionV1,
) -> Result<Option<String>, EffectJournalError> {
    if projection.verb_tallies.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(&projection.verb_tallies)
        .map(Some)
        .map_err(|_| EffectJournalError::Database)
}

fn bytes_held(projection: &LedgerProjectionV1) -> u64 {
    let text = |held: &Text| held.as_str().len() as u64;
    let maybe = |held: &Option<Text>| held.as_ref().map_or(0, text);
    let runs: u64 = projection
        .runs
        .iter()
        .map(|row| {
            text(&row.name)
                + row
                    .summary
                    .as_ref()
                    .map_or(0, |summary| summary.headlines.iter().map(text).sum::<u64>())
                /* The seat's two names count for the session's reason: a
                 * string the accounting skips is one a direct SQLite change
                 * could grow unwatched. */
                + row.coordinator.as_ref().map_or(0, |seat| {
                    seat.seat.len() as u64
                        + seat.actor.as_ref().map_or(0, |actor| actor.len() as u64)
                })
                + row.handover.as_ref().map_or(0, |policy| {
                    [&policy.on_quota_wall, &policy.on_classifier_decline]
                        .into_iter()
                        .flatten()
                        .map(pinned_bytes)
                        .sum::<u64>()
                })
                // The project's root and seat count for the seat's reason
                // (t-65286).
                + row.project.as_ref().map_or(0, |project| {
                    project.root.len() as u64
                        + project.seat.as_ref().map_or(0, |seat| seat.len() as u64)
                })
        })
        .sum();
    let tasks: u64 = projection
        .tasks
        .iter()
        .map(|row| text(&row.spec) + text(&row.title) + text(&row.result))
        .sum();
    let plain = |held: &Option<String>| held.as_ref().map_or(0, |one| one.len() as u64);
    let workers: u64 = projection
        .workers
        .iter()
        .map(|row| {
            let session = row.session.as_ref().map_or(0, |session| {
                session.id.len() as u64
                    + session
                        .transcript_path
                        .as_ref()
                        .map_or(0, |path| path.len() as u64)
            });
            maybe(&row.archive)
                + plain(&row.model)
                + plain(&row.effort)
                + plain(&row.checkout)
                + session
                + row.on_quota_wall.as_ref().map_or(0, pinned_bytes)
                + row
                    .exit_unconfirmed
                    .as_ref()
                    .map_or(0, |held| plain(&held.started))
        })
        .sum();
    let dispatches: u64 = projection
        .dispatches
        .iter()
        .map(|row| {
            plain(&row.retry_of)
                + plain(&row.source)
                + row
                    .session_history
                    .as_ref()
                    .map_or(0, |history| history.bytes() as u64)
                + row.remote.as_ref().map_or(0, |seat| {
                    seat.outbox
                        .iter()
                        .map(|item| (item.body.as_str().len() + item.payload.as_str().len()) as u64)
                        .sum()
                })
        })
        .sum();
    let attachments: u64 = projection
        .attachments
        .iter()
        .map(|row| {
            row.to_home
                .iter()
                .map(|item| (item.body.as_str().len() + item.payload.as_str().len()) as u64)
                .sum::<u64>()
        })
        .sum();
    let messages: u64 = projection
        .messages
        .iter()
        .map(|row| text(&row.body) + text(&row.subject) + text(&row.payload))
        .sum();
    let gates: u64 = projection
        .gates
        .iter()
        .map(|row| {
            text(&row.question) + text(&row.resolution) + row.options.iter().map(text).sum::<u64>()
        })
        .sum();
    /* A caller's name counts here for the same reason it counts in `served`:
     * it is somebody's text. Bounded by `MAX_NAME` rather than `MAX_PROSE`,
     * so it moves the number without moving the risk — but a `Text` the
     * accounting skips is a `Text` that could grow unwatched. */
    let bound: u64 = projection.bound.iter().map(|row| text(&row.caller)).sum();
    /* And the seat holding an open batch, for the same reason: it is a name
     * this window put in a row, and a `Text`-sized value the accounting skips
     * is one a direct SQLite change could grow unwatched. */
    let leases: u64 = projection
        .inboxes
        .iter()
        .map(|row| row.open.as_ref().map_or(0, |open| plain(&open.holder)))
        .sum();
    let served: u64 = projection
        .served
        .iter()
        .map(|row| {
            maybe(&row.caller)
                + text(&row.request)
                + maybe(&row.fingerprint)
                + plain(&row.verb)
                + match &row.answer {
                    ServedAnswer::Inline(held) => held.len() as u64,
                    ServedAnswer::Check(_) => 0,
                }
        })
        .sum();
    /* The tallies' verb names, for the seat's reason: bounded by the verb
     * table and the days kept, but a string the accounting skips is one a
     * direct SQLite change could grow unwatched. */
    let tallies: u64 = projection
        .verb_tallies
        .iter()
        .map(|row| row.verb.len() as u64)
        .sum();
    runs + tasks
        + workers
        + dispatches
        + attachments
        + messages
        + gates
        + bound
        + served
        + leases
        + tallies
}

type TableDigest = [u8; TABLE_DIGEST_BYTES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoredTableDigest {
    format_generation: u32,
    digest: TableDigest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredTableDigestRoot {
    Missing,
    Stale,
    /// A root of generation one, checked with that generation's digests.
    Previous(TableDigest),
    Current(TableDigest),
}

impl StoredTableDigestRoot {
    fn from_sql(
        format_generation: Option<i64>,
        digest: Option<Vec<u8>>,
    ) -> Result<Self, EffectJournalError> {
        let Some(format_generation) = format_generation else {
            return if digest.is_none() {
                Ok(Self::Missing)
            } else {
                Err(EffectJournalError::Corrupt)
            };
        };
        let format_generation =
            u32::try_from(format_generation).map_err(|_| EffectJournalError::Corrupt)?;
        let witness = |digest: Option<Vec<u8>>| -> Result<TableDigest, EffectJournalError> {
            digest
                .ok_or(EffectJournalError::Corrupt)?
                .try_into()
                .map_err(|_| EffectJournalError::Corrupt)
        };
        match format_generation {
            TABLE_DIGEST_FORMAT_GENERATION => Ok(Self::Current(witness(digest)?)),
            TABLE_DIGEST_FORMAT_GENERATION_V1 => Ok(Self::Previous(witness(digest)?)),
            _ => Ok(Self::Stale),
        }
    }
}

/// The semantic tables whose rows make up a projection.
///
/// The digest rows are metadata, not another part of the projection. Keeping
/// this list typed makes the digest and write paths share one set of names,
/// and [`Family`] says which table's rows hang off which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerTable {
    Runs,
    RunAutos,
    Tasks,
    TaskDeps,
    Gates,
    GateOptions,
    Attachments,
    Dispatches,
    Workers,
    Messages,
    Inboxes,
    InboxPending,
    InboxOpenMessages,
    Bound,
    Served,
    ServedMessages,
    Acked,
    AckedMessages,
}

impl LedgerTable {
    const ALL: [Self; LEDGER_TABLE_COUNT] = [
        Self::Runs,
        Self::RunAutos,
        Self::Tasks,
        Self::TaskDeps,
        Self::Gates,
        Self::GateOptions,
        Self::Attachments,
        Self::Dispatches,
        Self::Workers,
        Self::Messages,
        Self::Inboxes,
        Self::InboxPending,
        Self::InboxOpenMessages,
        Self::Bound,
        Self::Served,
        Self::ServedMessages,
        Self::Acked,
        Self::AckedMessages,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Runs => 0,
            Self::RunAutos => 1,
            Self::Tasks => 2,
            Self::TaskDeps => 3,
            Self::Gates => 4,
            Self::GateOptions => 5,
            Self::Attachments => 6,
            Self::Dispatches => 7,
            Self::Workers => 8,
            Self::Messages => 9,
            Self::Inboxes => 10,
            Self::InboxPending => 11,
            Self::InboxOpenMessages => 12,
            Self::Bound => 13,
            Self::Served => 14,
            Self::ServedMessages => 15,
            Self::Acked => 16,
            Self::AckedMessages => 17,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Runs => "ledger_runs",
            Self::RunAutos => "ledger_run_autos",
            Self::Tasks => "ledger_tasks",
            Self::TaskDeps => "ledger_task_deps",
            Self::Gates => "ledger_gates",
            Self::GateOptions => "ledger_gate_options",
            Self::Attachments => "ledger_attachments",
            Self::Dispatches => "ledger_dispatches",
            Self::Workers => "ledger_workers",
            Self::Messages => "ledger_messages",
            Self::Inboxes => "ledger_inboxes",
            Self::InboxPending => "ledger_inbox_pending",
            Self::InboxOpenMessages => "ledger_inbox_open_messages",
            Self::Bound => "ledger_bound",
            Self::Served => "ledger_served",
            Self::ServedMessages => "ledger_served_messages",
            Self::Acked => "ledger_acked",
            Self::AckedMessages => "ledger_acked_messages",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|table| table.name() == name)
    }
}

/// Generation one's digest of one table: its rows as one JSON document.
fn table_digest(value: &impl serde::Serialize) -> Result<TableDigest, EffectJournalError> {
    let encoded = serde_json::to_vec(value).map_err(|_| EffectJournalError::Corrupt)?;
    Ok(Sha256::digest(encoded).into())
}

fn hash_optional_text(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(value) => {
            hasher.update([1]);
            hasher.update((value.len() as u64).to_le_bytes());
            hasher.update(value.as_bytes());
        }
        None => hasher.update([0]),
    }
}

fn hash_optional_i64(hasher: &mut Sha256, value: Option<i64>) {
    match value {
        Some(value) => {
            hasher.update([1]);
            hasher.update(value.to_le_bytes());
        }
        None => hasher.update([0]),
    }
}

/// One receipt's columns, digested by hand — generation one's receipt
/// digest, and what `ledger_served_digests` still holds for each receipt.
fn served_row_digest(row: &ServedRow) -> TableDigest {
    let (
        caller,
        request,
        fingerprint,
        renderer,
        inline,
        check_run,
        check_address,
        check_delivery,
        filed_ms,
        expired,
        verb,
    ) = served_values(row);
    let mut hasher = Sha256::new();
    hash_optional_text(&mut hasher, caller);
    hasher.update((request.len() as u64).to_le_bytes());
    hasher.update(request.as_bytes());
    hash_optional_text(&mut hasher, fingerprint);
    hash_optional_text(&mut hasher, renderer);
    hash_optional_text(&mut hasher, inline);
    hash_optional_text(&mut hasher, check_run);
    hash_optional_text(&mut hasher, check_address);
    hash_optional_text(&mut hasher, check_delivery);
    hash_optional_i64(&mut hasher, filed_ms);
    hasher.update([u8::from(expired)]);
    /* Only a row that HAS a verb hashes it (t-6742): a row written before
     * the column digests byte-for-byte as it did, so a store full of them
     * is neither rewritten nor read as a new digest format — the same rule
     * the seat and the adoption generation followed (t-2512). */
    if verb.is_some() {
        hash_optional_text(&mut hasher, verb);
    }
    hasher.finalize().into()
}

fn served_row_digests(rows: &[ServedRow]) -> Vec<TableDigest> {
    rows.iter().map(served_row_digest).collect()
}

fn digest_rows(rows: &[TableDigest]) -> TableDigest {
    let mut hasher = Sha256::new();
    for row in rows {
        hasher.update(row);
    }
    hasher.finalize().into()
}

fn stored_table_digests(
    connection: &Connection,
    ledger_id: &str,
) -> Result<[Option<StoredTableDigest>; LedgerTable::ALL.len()], EffectJournalError> {
    let mut stored = [None; LedgerTable::ALL.len()];
    let mut statement = connection
        .prepare(
            "SELECT table_name, format_generation, digest FROM ledger_table_digests
              WHERE ledger_id = ?1",
        )
        .map_err(|_| EffectJournalError::Database)?;
    let mut rows = statement
        .query([ledger_id])
        .map_err(|_| EffectJournalError::Database)?;
    while let Some(row) = rows.next().map_err(|_| EffectJournalError::Database)? {
        let name: String = row.get(0).map_err(|_| EffectJournalError::Database)?;
        let Some(table) = LedgerTable::from_name(&name) else {
            continue;
        };
        let format_generation = row
            .get::<_, i64>(1)
            .map_err(|_| EffectJournalError::Database)?;
        let digest = row
            .get::<_, Vec<u8>>(2)
            .map_err(|_| EffectJournalError::Database)?
            .try_into()
            .map_err(|_| EffectJournalError::Corrupt)?;
        stored[table.index()] = Some(StoredTableDigest {
            format_generation: u32::try_from(format_generation)
                .map_err(|_| EffectJournalError::Corrupt)?,
            digest,
        });
    }
    Ok(stored)
}

/// Generation one's digests of a projection, made once and only when a
/// witness of that generation is there to be checked.
struct FirstGeneration<'a> {
    projection: &'a LedgerProjectionV1,
    digests: Option<[TableDigest; LedgerTable::ALL.len()]>,
}

impl FirstGeneration<'_> {
    fn digests(&mut self) -> Result<[TableDigest; LedgerTable::ALL.len()], EffectJournalError> {
        if let Some(digests) = self.digests {
            return Ok(digests);
        }
        let digests = table_digests_v1(self.projection)?;
        self.digests = Some(digests);
        Ok(digests)
    }
}

/// Refuse rows that disagree with a digest from their successful write.
///
/// A missing digest remains the additive-upgrade boundary: stores from before
/// selective writes, and stores that predate a newly introduced table, have no
/// digest to compare until their next write seeds one. A digest of generation
/// one is still evidence: it is checked with generation one's own serializer
/// before it goes (t-82988), so the store a person upgrades is read against
/// what its last write said. A digest from a generation this window does not
/// know is stale metadata rather than evidence. Both are removed only after
/// every witness for this ledger has passed, and the next write reseeds them.
fn require_table_integrity(
    connection: &Connection,
    ledger_id: &str,
    expected: &[TableDigest; FAMILY_COUNT],
    first_generation: &mut FirstGeneration<'_>,
) -> Result<(), EffectJournalError> {
    let stored = stored_table_digests(connection, ledger_id)?;
    for table in LedgerTable::ALL {
        let Some(stored) = stored[table.index()] else {
            continue;
        };
        let witnessed = match stored.format_generation {
            TABLE_DIGEST_FORMAT_GENERATION => {
                Family::owning(table).map(|family| expected[family.index()])
            }
            TABLE_DIGEST_FORMAT_GENERATION_V1 => Some(first_generation.digests()?[table.index()]),
            _ => None,
        };
        if witnessed.is_some_and(|digest| digest != stored.digest) {
            return Err(EffectJournalError::Corrupt);
        }
    }
    connection
        .execute(
            "DELETE FROM ledger_table_digests
              WHERE ledger_id = ?1 AND format_generation <> ?2",
            params![ledger_id, i64::from(TABLE_DIGEST_FORMAT_GENERATION)],
        )
        .map_err(|_| EffectJournalError::Database)?;
    Ok(())
}

/// Refuse a write when a semantic table disappeared underneath the store.
///
/// Selective writes intentionally skip unchanged tables, so a missing table
/// cannot be discovered by its own DELETE anymore. The old full rewrite got
/// this check accidentally from walking every table; keep the failure closed
/// without paying for a row count or a full read of each table.
fn require_ledger_tables(connection: &Connection) -> Result<(), EffectJournalError> {
    let mut found = [false; LedgerTable::ALL.len()];
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name LIKE 'ledger_%'")
        .map_err(|_| EffectJournalError::Database)?;
    let mut rows = statement
        .query([])
        .map_err(|_| EffectJournalError::Database)?;
    while let Some(row) = rows.next().map_err(|_| EffectJournalError::Database)? {
        let name: String = row.get(0).map_err(|_| EffectJournalError::Database)?;
        if let Some(table) = LedgerTable::from_name(&name) {
            found[table.index()] = true;
        }
    }
    if found.into_iter().all(|present| present) {
        Ok(())
    } else {
        Err(EffectJournalError::Database)
    }
}

/// Both integrity formats hash the worker columns that older readers see.
fn worker_for_integrity(row: &WorkerRow) -> Cow<'_, WorkerRow> {
    if row.written_superseded.is_some() {
        Cow::Owned(WorkerRow {
            written_superseded: None,
            ..row.clone()
        })
    } else {
        Cow::Borrowed(row)
    }
}

/// Generation one's digests: each table hashed as one JSON document.
///
/// No longer written. Kept, byte for byte, to check the witnesses a store
/// written before generation two still holds (t-82988).
fn table_digests_v1(
    projection: &LedgerProjectionV1,
) -> Result<[TableDigest; LedgerTable::ALL.len()], EffectJournalError> {
    let run_autos = projection
        .runs
        .iter()
        .map(|row| row.auto.as_ref())
        .collect::<Vec<_>>();
    let task_deps = projection
        .tasks
        .iter()
        .map(|row| &row.deps)
        .collect::<Vec<_>>();
    let gate_options = projection
        .gates
        .iter()
        .map(|row| &row.options)
        .collect::<Vec<_>>();
    let inbox_pending = projection
        .inboxes
        .iter()
        .map(|row| &row.pending)
        .collect::<Vec<_>>();
    let inbox_open_messages = projection
        .inboxes
        .iter()
        .map(|row| row.open.as_ref().map(|open| &open.messages))
        .collect::<Vec<_>>();
    let served_messages = projection
        .served
        .iter()
        .map(|row| match &row.answer {
            ServedAnswer::Inline(_) => None,
            ServedAnswer::Check(about) => Some(&about.messages),
        })
        .collect::<Vec<_>>();
    let acked_messages = projection
        .acked
        .iter()
        .map(|row| row.messages.as_ref())
        .collect::<Vec<_>>();
    let served_rows = served_row_digests(&projection.served);
    let workers = projection
        .workers
        .iter()
        .map(worker_for_integrity)
        .collect::<Vec<_>>();

    Ok([
        table_digest(&projection.runs)?,
        table_digest(&run_autos)?,
        table_digest(&projection.tasks)?,
        table_digest(&task_deps)?,
        table_digest(&projection.gates)?,
        table_digest(&gate_options)?,
        table_digest(&projection.attachments)?,
        table_digest(&projection.dispatches)?,
        table_digest(&workers)?,
        table_digest(&projection.messages)?,
        table_digest(&projection.inboxes)?,
        table_digest(&inbox_pending)?,
        table_digest(&inbox_open_messages)?,
        table_digest(&projection.bound)?,
        digest_rows(&served_rows),
        table_digest(&served_messages)?,
        table_digest(&projection.acked)?,
        table_digest(&acked_messages)?,
    ])
}

/// A table that owns rows, with the tables that hang rows off it (t-82988).
///
/// Generation two digests, compares and writes a family a row at a time. A
/// row's digest is its JSON, children included, so a child table keeps no
/// digest of its own — its parent's covers it — and rewriting a row rewrites
/// its children with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Runs,
    Tasks,
    Gates,
    Attachments,
    Dispatches,
    Workers,
    Messages,
    Inboxes,
    Bound,
    Served,
    Acked,
}

const FAMILY_COUNT: usize = 11;

/// Statements one write keeps prepared: an insert and a range delete for
/// every table and for the receipts' digests, and the upsert of a table's
/// digest — one row at a time, so each is prepared once per write.
const WRITE_STATEMENTS: usize = 2 * (LEDGER_TABLE_COUNT + 2);

impl Family {
    /// In the order the head's root digests them.
    const ALL: [Self; FAMILY_COUNT] = [
        Self::Runs,
        Self::Tasks,
        Self::Gates,
        Self::Attachments,
        Self::Dispatches,
        Self::Workers,
        Self::Messages,
        Self::Inboxes,
        Self::Bound,
        Self::Served,
        Self::Acked,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Runs => 0,
            Self::Tasks => 1,
            Self::Gates => 2,
            Self::Attachments => 3,
            Self::Dispatches => 4,
            Self::Workers => 5,
            Self::Messages => 6,
            Self::Inboxes => 7,
            Self::Bound => 8,
            Self::Served => 9,
            Self::Acked => 10,
        }
    }

    /// The table the family's own rows sit in.
    const fn table(self) -> LedgerTable {
        match self {
            Self::Runs => LedgerTable::Runs,
            Self::Tasks => LedgerTable::Tasks,
            Self::Gates => LedgerTable::Gates,
            Self::Attachments => LedgerTable::Attachments,
            Self::Dispatches => LedgerTable::Dispatches,
            Self::Workers => LedgerTable::Workers,
            Self::Messages => LedgerTable::Messages,
            Self::Inboxes => LedgerTable::Inboxes,
            Self::Bound => LedgerTable::Bound,
            Self::Served => LedgerTable::Served,
            Self::Acked => LedgerTable::Acked,
        }
    }

    /// Each child table, with the column naming its parent's ordinal.
    const fn children(self) -> &'static [(LedgerTable, &'static str)] {
        match self {
            Self::Runs => &[(LedgerTable::RunAutos, "run_ordinal")],
            Self::Tasks => &[(LedgerTable::TaskDeps, "task_ordinal")],
            Self::Gates => &[(LedgerTable::GateOptions, "gate_ordinal")],
            Self::Inboxes => &[
                (LedgerTable::InboxPending, "inbox_ordinal"),
                (LedgerTable::InboxOpenMessages, "inbox_ordinal"),
            ],
            Self::Served => &[(LedgerTable::ServedMessages, "served_ordinal")],
            Self::Acked => &[(LedgerTable::AckedMessages, "acked_ordinal")],
            Self::Attachments | Self::Dispatches | Self::Workers | Self::Messages | Self::Bound => {
                &[]
            }
        }
    }

    /// Whether the family's rows belong to runs, one run's after another's.
    const fn by_run(self) -> bool {
        !matches!(self, Self::Runs | Self::Bound | Self::Served)
    }

    /// The family whose own rows sit in `table`.
    fn owning(table: LedgerTable) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.table() == table)
    }

    fn rows(self, projection: &LedgerProjectionV1) -> usize {
        match self {
            Self::Runs => projection.runs.len(),
            Self::Tasks => projection.tasks.len(),
            Self::Gates => projection.gates.len(),
            Self::Attachments => projection.attachments.len(),
            Self::Dispatches => projection.dispatches.len(),
            Self::Workers => projection.workers.len(),
            Self::Messages => projection.messages.len(),
            Self::Inboxes => projection.inboxes.len(),
            Self::Bound => projection.bound.len(),
            Self::Served => projection.served.len(),
            Self::Acked => projection.acked.len(),
        }
    }

    /// The run a row belongs to, for a family whose rows belong to runs.
    fn run_of(self, projection: &LedgerProjectionV1, at: usize) -> Option<&str> {
        match self {
            Self::Tasks => Some(projection.tasks[at].run.as_str()),
            Self::Gates => Some(projection.gates[at].run.as_str()),
            Self::Attachments => Some(projection.attachments[at].run.as_str()),
            Self::Dispatches => Some(projection.dispatches[at].run.as_str()),
            Self::Workers => Some(projection.workers[at].run.as_str()),
            Self::Messages => Some(projection.messages[at].run.as_str()),
            Self::Inboxes => Some(projection.inboxes[at].run.as_str()),
            Self::Acked => Some(projection.acked[at].run.as_str()),
            Self::Runs | Self::Bound | Self::Served => None,
        }
    }

    /// One run's share of this family in a marked export.
    const fn share(self, run: &RunShare) -> Option<Share> {
        match self {
            Self::Tasks => Some(run.tasks),
            Self::Gates => Some(run.gates),
            Self::Attachments => Some(run.attachments),
            Self::Dispatches => Some(run.dispatches),
            Self::Workers => Some(run.workers),
            Self::Messages => Some(run.messages),
            Self::Inboxes => Some(run.inboxes),
            Self::Acked => Some(run.acked),
            Self::Runs | Self::Bound | Self::Served => None,
        }
    }

    /// The SHA-256 of one row's JSON, children included, and the bytes it
    /// took.
    fn row_digest(
        self,
        projection: &LedgerProjectionV1,
        at: usize,
    ) -> Result<(TableDigest, u64), EffectJournalError> {
        let encoded = match self {
            Self::Runs => serde_json::to_vec(&projection.runs[at]),
            Self::Tasks => serde_json::to_vec(&projection.tasks[at]),
            Self::Gates => serde_json::to_vec(&projection.gates[at]),
            Self::Attachments => serde_json::to_vec(&projection.attachments[at]),
            Self::Dispatches => serde_json::to_vec(&projection.dispatches[at]),
            Self::Workers => serde_json::to_vec(&worker_for_integrity(&projection.workers[at])),
            Self::Messages => serde_json::to_vec(&projection.messages[at]),
            Self::Inboxes => serde_json::to_vec(&projection.inboxes[at]),
            Self::Bound => serde_json::to_vec(&projection.bound[at]),
            Self::Served => serde_json::to_vec(&projection.served[at]),
            Self::Acked => serde_json::to_vec(&projection.acked[at]),
        }
        .map_err(|_| EffectJournalError::Corrupt)?;
        Ok((Sha256::digest(&encoded).into(), encoded.len() as u64))
    }
}

/// Where a family's rows sit on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// A row's ordinal is its place in the table: a family no run owns,
    /// rows not grouped run by run, and every table generation one wrote.
    Dense,
    /// A row's ordinal is its run's place in the runs, shifted above the
    /// row's place among its run's rows (t-82988). A letter added to a run
    /// moves no row of any run after it, where a dense ordinal moved them
    /// all.
    ByRun,
}

/// The bits of a [`Layout::ByRun`] ordinal that number a row within its run.
const RUN_ROW_BITS: u32 = 32;

impl Layout {
    /// The ordinal of the first row of segment `at`.
    fn base(self, at: usize) -> Result<i64, EffectJournalError> {
        match self {
            Self::Dense => Ok(0),
            Self::ByRun => ordinal(at)?
                .checked_mul(1 << RUN_ROW_BITS)
                .ok_or(EffectJournalError::Corrupt),
        }
    }
}

/// A run's share of an export that marks them, or the receipts' share.
#[derive(Clone, Copy)]
struct Marks<'a> {
    runs: &'a [RunShare],
    served: Share,
}

/// One segment of a family in a projection: where its rows start, how many
/// there are, and the stamp of the list they came from — zero when no
/// marked export said.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    rows: usize,
    edit: u64,
}

/// One run's rows of one family as digests — or a whole family's, laid out
/// densely.
struct Segment {
    /// Where the rows start in the projection the digests were made of.
    start: usize,
    rows: Vec<TableDigest>,
    /// The digest state over `rows`, so rows appended later are fed alone.
    state: Sha256,
    edit: u64,
}

impl Segment {
    fn digest(&self) -> TableDigest {
        self.state.clone().finalize().into()
    }
}

/// One family as a write lays it down: where its rows go, and their
/// digests.
struct Laid {
    layout: Layout,
    /// One per run for [`Layout::ByRun`] — a run with no rows has an empty
    /// one — and one for [`Layout::Dense`].
    segments: Vec<Segment>,
    digest: TableDigest,
}

/// One family as the last write left it.
struct Kept {
    /// Whether its rows sit on disk exactly where `laid` puts them. False
    /// for rows a writer of generation one laid out densely: the first
    /// change to such a family rewrites it whole.
    placed: bool,
    laid: Laid,
}

/// What the last write of one ledger left in a store (t-82988).
///
/// Kept by the store's handle ([`WrittenLedgers`]) and trusted only while the
/// head still says what that write left it saying — the same revision and the
/// same root. A write whose transaction did not commit, or a writer that went
/// around this memory, moves one of the two, and the next write starts again
/// from the digests stored beside the rows.
pub(crate) struct Written {
    revision: u64,
    root: Option<TableDigest>,
    families: Vec<Kept>,
    unstamped: UnstampedRows,
    /// The rows an open digested, until the boot that follows compares them
    /// with its ledger's ([`WrittenLedgers::adopt_lists`]) or the first write
    /// goes without. `None` for a memory a write left.
    as_opened: Option<LedgerProjectionV1>,
}

/// The rows of the families no list stamps ([`Family::Runs`], [`Family::Bound`]),
/// as the kept digests were made of them (t-85378).
///
/// A run's own row sits beside its lists on the [`Run`], so anything that
/// reaches one of its lists also reaches the row, and a stamp on the runs
/// would move with every letter. There are few of these rows, so they are
/// kept whole and compared: a row equal to the one kept has its digest, and
/// only a row that moved is serialized and hashed.
///
/// [`Run`]: zerocode_core::orchestration::Run
struct UnstampedRows {
    runs: Vec<zerocode_core::orchestration::RunRow>,
    bound: Vec<zerocode_core::orchestration::BoundRow>,
}

impl UnstampedRows {
    fn of(projection: &LedgerProjectionV1) -> Self {
        Self {
            runs: projection.runs.clone(),
            bound: projection.bound.clone(),
        }
    }

    /// Whether row `at` of `family` in `projection` is the row kept here.
    fn holds(&self, family: Family, projection: &LedgerProjectionV1, at: usize) -> bool {
        match family {
            Family::Runs => self.runs.get(at) == projection.runs.get(at),
            Family::Bound => self.bound.get(at) == projection.bound.get(at),
            _ => false,
        }
    }
}

impl Written {
    fn describes(&self, head: &HeadNow) -> bool {
        self.revision == head.revision
            && match (self.root, head.root) {
                (Some(kept), Some(StoredTableDigestRoot::Current(stored))) => kept == stored,
                (None, Some(StoredTableDigestRoot::Missing)) => true,
                _ => false,
            }
    }
}

/// Sizes and revision only: the digests are this process's bookkeeping.
impl std::fmt::Debug for Written {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Written")
            .field("revision", &self.revision)
            .field(
                "rows",
                &self
                    .families
                    .iter()
                    .map(|kept| {
                        kept.laid
                            .segments
                            .iter()
                            .map(|segment| segment.rows.len())
                            .sum::<usize>()
                    })
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

/// What each ledger's last write left in one store, shared by every handle
/// to that store ([`crate::workflow_store::WorkflowStore`]).
#[derive(Debug, Clone, Default)]
pub struct WrittenLedgers(
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Written>>>,
);

impl WrittenLedgers {
    /// Hold what an open found, ledger by ledger.
    pub(crate) fn remember(&self, found: Vec<(String, Written)>) {
        let mut held = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.extend(found);
    }

    /// Tell the memory of `ledger_id` which lists hold the rows its open
    /// digested, now that a ledger has been built (t-85378), and answer whether
    /// it took that.
    ///
    /// An open digests every row and has no lists to name, so without this the
    /// first marked export matches nothing the memory holds and digests the
    /// same rows a second time. The export is compared row for row with the very
    /// rows those digests were made of. A row's digest is a function of the row,
    /// so on a match the first write finds what a whole digest would have found,
    /// and the store ends up the same to the byte. Anything else — a row changed
    /// between the open and the boot's read, another writer, a rebuild that put
    /// rows in another order — takes nothing, and the first write digests as it
    /// always did. No judgement on a store changes here, in either direction.
    ///
    /// All or nothing, and once: the rows the open read are let go either way.
    pub(crate) fn adopt_lists(&self, ledger_id: &str, export: &MarkedExport) -> bool {
        let marks = LedgerRows::Marked(export).marks();
        let mut held = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(kept) = held.get_mut(ledger_id) else {
            return false;
        };
        let Some(as_opened) = kept.as_opened.take() else {
            return false;
        };
        if *export.projection() != as_opened {
            return false;
        }
        let mut lists = Vec::with_capacity(FAMILY_COUNT);
        for family in Family::ALL {
            let (layout, spans) = spans(family, export.projection(), marks);
            let laid = &kept.families[family.index()].laid;
            let same_rows = laid.layout == layout
                && laid.segments.len() == spans.len()
                && laid.segments.iter().zip(&spans).all(|(segment, span)| {
                    segment.start == span.start && segment.rows.len() == span.rows
                });
            if !same_rows {
                return false;
            }
            lists.push(spans);
        }
        for (one, spans) in kept.families.iter_mut().zip(lists) {
            for (segment, span) in one.laid.segments.iter_mut().zip(spans) {
                segment.edit = span.edit;
            }
        }
        true
    }
}

/// The head as a write finds it.
struct HeadNow {
    revision: u64,
    updated_at_ms: i64,
    /// `None` when the stored root cannot be read; such a head is never one
    /// a memory describes.
    root: Option<StoredTableDigestRoot>,
}

fn head_now(
    connection: &Connection,
    ledger_id: &str,
) -> Result<Option<HeadNow>, EffectJournalError> {
    connection
        .query_row(
            "SELECT revision, updated_at_ms, table_digest_format_generation, table_digest_root
               FROM orchestration_ledger_heads WHERE ledger_id = ?1",
            [ledger_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|_| EffectJournalError::Database)?
        .map(|(revision, updated_at_ms, generation, root)| {
            Ok(HeadNow {
                revision: from_sql_u64(revision)?,
                updated_at_ms,
                root: StoredTableDigestRoot::from_sql(generation, root).ok(),
            })
        })
        .transpose()
}

/// Where each segment of a family sits in a projection, and which layout
/// puts them on disk.
///
/// A marked export says it outright: its runs' shares are its segments, in
/// the order of its runs. Anything else is read off the rows — grouped run
/// by run in the order of the runs, or laid out densely.
fn spans(
    family: Family,
    projection: &LedgerProjectionV1,
    marks: Option<Marks<'_>>,
) -> (Layout, Vec<Span>) {
    let rows = family.rows(projection);
    let whole = |edit: u64| {
        vec![Span {
            start: 0,
            rows,
            edit,
        }]
    };
    if family.by_run() {
        if let Some(marks) = marks.filter(|marks| marks.runs.len() == projection.runs.len()) {
            let mut start = 0;
            let mut spans = Vec::with_capacity(marks.runs.len());
            for run in marks.runs {
                let share = family.share(run).unwrap_or_default();
                spans.push(Span {
                    start,
                    rows: share.rows,
                    edit: share.edit,
                });
                start += share.rows;
            }
            if start == rows && spans.iter().all(|span| fits_a_run(span.rows)) {
                return (Layout::ByRun, spans);
            }
        }
        return match grouped(family, projection) {
            Some(spans) => (Layout::ByRun, spans),
            None => (Layout::Dense, whole(0)),
        };
    }
    let edit = match (family, marks) {
        (Family::Served, Some(marks)) => marks.served.edit,
        _ => 0,
    };
    (Layout::Dense, whole(edit))
}

const fn fits_a_run(rows: usize) -> bool {
    (rows as u64) < (1 << RUN_ROW_BITS)
}

/// A family's rows split by run, when they lie run by run in the order of
/// the runs with each run's rows together; `None` when they do not.
fn grouped(family: Family, projection: &LedgerProjectionV1) -> Option<Vec<Span>> {
    let mut counts = vec![0_usize; projection.runs.len()];
    let mut place = 0;
    for at in 0..family.rows(projection) {
        let run = family.run_of(projection, at)?;
        while projection.runs.get(place)?.id != run {
            place += 1;
        }
        counts[place] += 1;
    }
    let mut start = 0;
    let mut spans = Vec::with_capacity(counts.len());
    for rows in counts {
        if !fits_a_run(rows) {
            return None;
        }
        spans.push(Span {
            start,
            rows,
            edit: 0,
        });
        start += rows;
    }
    Some(spans)
}

/// Lay one family out for a write, digesting only the rows the kept
/// memory cannot vouch for.
fn lay_out(
    family: Family,
    projection: &LedgerProjectionV1,
    marks: Option<Marks<'_>>,
    kept: Option<&Kept>,
    unstamped: Option<&UnstampedRows>,
    work: &mut WriteWork,
) -> Result<Laid, EffectJournalError> {
    let (layout, spans) = spans(family, projection, marks);
    let kept = kept.filter(|kept| kept.laid.layout == layout);
    let mut segments = Vec::with_capacity(spans.len());
    for (at, span) in spans.into_iter().enumerate() {
        let before = kept.and_then(|kept| kept.laid.segments.get(at));
        segments.push(segment(family, projection, span, before, unstamped, work)?);
    }
    let digest = digest_rows(
        &segments
            .iter()
            .filter(|segment| !segment.rows.is_empty())
            .map(Segment::digest)
            .collect::<Vec<_>>(),
    );
    Ok(Laid {
        layout,
        segments,
        digest,
    })
}

/// One segment's digests: the rows the memory holds when the list they
/// came from has only been appended to since, and the rest digested now.
///
/// The last row the memory holds is digested again when rows were appended
/// after it, as a witness that the list is the one the memory saw — a stamp
/// kept by a copy whose rows went another way would fail it. A list of the
/// same stamp and the same length has no witness: nothing is digested, and
/// the memory is believed. That rests on [`zerocode_core::orchestration::Marked`]'s
/// rule that a copy and its original are never both appended to.
///
/// A family no list stamps comes with its rows kept whole ([`UnstampedRows`]):
/// a row equal to the kept one has the kept digest.
fn segment(
    family: Family,
    projection: &LedgerProjectionV1,
    span: Span,
    before: Option<&Segment>,
    unstamped: Option<&UnstampedRows>,
    work: &mut WriteWork,
) -> Result<Segment, EffectJournalError> {
    let mut digest_row = |at: usize| {
        if let Some(kept) = before
            .and_then(|before| before.rows.get(at - span.start))
            .filter(|_| unstamped.is_some_and(|rows| rows.holds(family, projection, at)))
        {
            return Ok(*kept);
        }
        let (row, bytes) = family.row_digest(projection, at)?;
        work.rows_digested += 1;
        work.bytes_digested += bytes;
        Ok::<_, EffectJournalError>(row)
    };
    let appended_to = before.filter(|before| {
        span.edit != 0 && before.edit == span.edit && span.rows >= before.rows.len()
    });
    let kept = match appended_to {
        Some(before) if span.rows > before.rows.len() && !before.rows.is_empty() => {
            let last = digest_row(span.start + before.rows.len() - 1)?;
            (before.rows.last() == Some(&last)).then_some(before)
        }
        other => other,
    };
    let (mut rows, mut state) = match kept {
        Some(before) => (before.rows.clone(), before.state.clone()),
        None => (Vec::with_capacity(span.rows), Sha256::new()),
    };
    rows.reserve(span.rows - rows.len());
    for at in span.start + rows.len()..span.start + span.rows {
        let row = digest_row(at)?;
        state.update(row);
        rows.push(row);
    }
    Ok(Segment {
        start: span.start,
        rows,
        state,
        edit: span.edit,
    })
}

/// Bring one family's rows on disk to `laid`: row by row where the kept
/// memory knows what is there, whole where it does not and the stored
/// digest says the family moved. Answers whether the rows now sit where
/// `laid` puts them, and how many rows were written.
fn reconcile(
    connection: &Connection,
    ledger_id: &str,
    projection: &LedgerProjectionV1,
    family: Family,
    laid: &Laid,
    kept: Option<&Kept>,
    stored: Option<StoredTableDigest>,
) -> Result<(bool, u64), EffectJournalError> {
    let mut written = 0;
    if let Some(kept) = kept.filter(|kept| kept.placed && kept.laid.layout == laid.layout) {
        /* Every row that leaves goes before any row arrives: a row a fold
         * moved up a place still holds its old place until then, and its id
         * is unique in the table. Neighbouring places leave as one range. */
        let mut leaving: Vec<(i64, i64)> = Vec::new();
        let mut arriving: Vec<(usize, i64)> = Vec::new();
        let mut leave = |from: i64, to: i64| match leaving.last_mut() {
            Some((_, end)) if *end == from => *end = to,
            _ => leaving.push((from, to)),
        };
        for at in 0..kept.laid.segments.len().max(laid.segments.len()) {
            let before = kept
                .laid
                .segments
                .get(at)
                .map_or(&[][..], |segment| segment.rows.as_slice());
            let (after, start) = laid.segments.get(at).map_or((&[][..], 0), |segment| {
                (segment.rows.as_slice(), segment.start)
            });
            let base = laid.layout.base(at)?;
            let shared = before.len().min(after.len());
            for row in 0..shared {
                if before[row] != after[row] {
                    let place = base + ordinal(row)?;
                    leave(place, place + 1);
                    arriving.push((start + row, place));
                }
            }
            if before.len() > shared {
                leave(base + ordinal(shared)?, base + ordinal(before.len())?);
            }
            for row in shared..after.len() {
                arriving.push((start + row, base + ordinal(row)?));
            }
        }
        for (from, to) in leaving {
            delete_rows(connection, ledger_id, family, from, to)?;
        }
        for (at, place) in arriving {
            written += insert_row(connection, ledger_id, projection, family, at, place)?;
        }
        return Ok((true, written));
    }
    let unchanged = stored.is_some_and(|stored| {
        stored.format_generation == TABLE_DIGEST_FORMAT_GENERATION && stored.digest == laid.digest
    });
    if unchanged {
        /* The rows are the rows this write holds, but nobody here saw them
         * written: read where they sit, so the family's next change is a
         * row and not a rewrite. */
        return Ok((placed(connection, ledger_id, family, laid)?, 0));
    }
    delete_rows(connection, ledger_id, family, 0, i64::MAX)?;
    for (at, segment) in laid.segments.iter().enumerate() {
        let base = laid.layout.base(at)?;
        for row in 0..segment.rows.len() {
            written += insert_row(
                connection,
                ledger_id,
                projection,
                family,
                segment.start + row,
                base + ordinal(row)?,
            )?;
        }
    }
    Ok((true, written))
}

/// Run one prepared statement, keeping it for the next row.
fn put(
    connection: &Connection,
    sql: &str,
    values: impl rusqlite::Params,
) -> Result<(), EffectJournalError> {
    connection
        .prepare_cached(sql)
        .and_then(|mut statement| statement.execute(values))
        .map(drop)
        .map_err(|_| EffectJournalError::Database)
}

/// Remove a family's rows whose ordinals lie in `from..to`, their children
/// first.
fn delete_rows(
    connection: &Connection,
    ledger_id: &str,
    family: Family,
    from: i64,
    to: i64,
) -> Result<(), EffectJournalError> {
    for (child, parent) in family.children() {
        put(
            connection,
            &format!(
                "DELETE FROM {} WHERE ledger_id = ?1 AND {parent} >= ?2 AND {parent} < ?3",
                child.name()
            ),
            params![ledger_id, from, to],
        )?;
    }
    if family == Family::Served {
        put(
            connection,
            "DELETE FROM ledger_served_digests
              WHERE ledger_id = ?1 AND ordinal >= ?2 AND ordinal < ?3",
            params![ledger_id, from, to],
        )?;
    }
    put(
        connection,
        &format!(
            "DELETE FROM {} WHERE ledger_id = ?1 AND ordinal >= ?2 AND ordinal < ?3",
            family.table().name()
        ),
        params![ledger_id, from, to],
    )
}

/// Write a ledger into the tables, replacing whatever was there.
///
/// The head is moved with the same compare-and-set schema four used — the
/// revision the caller expects, or nothing happens — and the families whose
/// stored digests moved are rewritten inside the caller's transaction, so a
/// ledger is never half of two. With no memory of what is on disk, a family
/// that moved is rewritten whole; [`write_remembered`] writes its rows.
pub fn write(
    connection: &Connection,
    ledger_id: &str,
    expected_revision: u64,
    next_revision: u64,
    projection: &LedgerProjectionV1,
    at_ms: i64,
) -> Result<(), EffectJournalError> {
    write_with(
        connection,
        ledger_id,
        expected_revision,
        next_revision,
        LedgerRows::Bare(projection),
        None,
        at_ms,
    )
    .map(drop)
}

/// Write a ledger through the store's memory of what it last wrote
/// (t-82988): a family's rows are compared row by row with what the memory
/// says the disk holds, and only the rows that differ are written. A marked
/// export lets the comparison skip every run whose rows have not moved since,
/// so one letter is one row digested and one row written.
pub fn write_remembered(
    connection: &Connection,
    written: &WrittenLedgers,
    ledger_id: &str,
    expected_revision: u64,
    next_revision: u64,
    rows: LedgerRows<'_>,
    at_ms: i64,
) -> Result<(), EffectJournalError> {
    let mut held = written
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Taken out, and put back only by a write that succeeded: a write that
    // failed half-way leaves no memory to trust.
    let kept = held.remove(ledger_id);
    let now = write_with(
        connection,
        ledger_id,
        expected_revision,
        next_revision,
        rows,
        kept,
        at_ms,
    )?;
    held.insert(ledger_id.to_string(), now);
    Ok(())
}

fn write_with(
    connection: &Connection,
    ledger_id: &str,
    expected_revision: u64,
    next_revision: u64,
    rows: LedgerRows<'_>,
    kept: Option<Written>,
    at_ms: i64,
) -> Result<Written, EffectJournalError> {
    if at_ms < 0 {
        return Err(EffectJournalError::InvalidInput { field: "now_ms" });
    }
    let projection = rows.projection();
    let held_bytes = to_sql_u64(bytes_held(projection))?;
    let current = head_now(connection, ledger_id)?;
    if current
        .as_ref()
        .is_some_and(|head| at_ms < head.updated_at_ms)
    {
        return Err(EffectJournalError::TimestampRegression);
    }
    let kept = kept.filter(|kept| current.as_ref().is_some_and(|head| kept.describes(head)));
    let marks = rows.marks();
    let mut work = WriteWork {
        writes: 1,
        ..WriteWork::ZERO
    };
    let digesting = std::time::Instant::now();
    let laid = Family::ALL
        .into_iter()
        .map(|family| {
            lay_out(
                family,
                projection,
                marks,
                kept.as_ref().map(|kept| &kept.families[family.index()]),
                kept.as_ref().map(|kept| &kept.unstamped),
                &mut work,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let digest_root = digest_rows(&laid.iter().map(|laid| laid.digest).collect::<Vec<_>>());
    work.digest_ns = nanos_since(digesting);
    match current {
        Some(_) => {
            let changed = connection
                .execute(
                    "UPDATE orchestration_ledger_heads
                        SET revision = ?1, next_id = ?2, bytes_held = ?3, updated_at_ms = ?4,
                            retention_days = ?7, swept_at_ms = ?8,
                            table_digest_format_generation = ?9, table_digest_root = ?10,
                            verb_tallies = ?11
                      WHERE ledger_id = ?5 AND revision = ?6",
                    params![
                        to_sql_u64(next_revision)?,
                        to_sql_u64(projection.next_id)?,
                        held_bytes,
                        at_ms,
                        ledger_id,
                        to_sql_u64(expected_revision)?,
                        i64::from(projection.retention_days),
                        projection.swept_at_ms.max(0),
                        i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                        digest_root.as_slice(),
                        verb_tallies_column(projection)?,
                    ],
                )
                .map_err(|_| EffectJournalError::Database)?;
            if changed != 1 {
                return Err(EffectJournalError::RevisionMismatch);
            }
        }
        None if expected_revision == 0 => {
            connection
                .execute(
                    "INSERT INTO orchestration_ledger_heads (
                        ledger_id, revision, next_id, bytes_held, updated_at_ms,
                        retention_days, swept_at_ms,
                        table_digest_format_generation, table_digest_root,
                        verb_tallies
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        ledger_id,
                        to_sql_u64(next_revision)?,
                        to_sql_u64(projection.next_id)?,
                        held_bytes,
                        at_ms,
                        i64::from(projection.retention_days),
                        projection.swept_at_ms.max(0),
                        i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                        digest_root.as_slice(),
                        verb_tallies_column(projection)?,
                    ],
                )
                .map_err(|_| EffectJournalError::Database)?;
        }
        None => return Err(EffectJournalError::RevisionMismatch),
    }

    require_ledger_tables(connection)?;
    connection.set_prepared_statement_cache_capacity(WRITE_STATEMENTS);
    let stored = stored_table_digests(connection, ledger_id)?;
    let writing = std::time::Instant::now();
    let mut families = Vec::with_capacity(FAMILY_COUNT);
    for (family, laid) in Family::ALL.into_iter().zip(laid) {
        let table = family.table();
        let before = stored[table.index()];
        let (placed, rows_written) = reconcile(
            connection,
            ledger_id,
            projection,
            family,
            &laid,
            kept.as_ref().map(|kept| &kept.families[family.index()]),
            before,
        )?;
        work.rows_written += rows_written;
        let witness = StoredTableDigest {
            format_generation: TABLE_DIGEST_FORMAT_GENERATION,
            digest: laid.digest,
        };
        if before != Some(witness) {
            put(
                connection,
                "INSERT INTO ledger_table_digests (
                    ledger_id, table_name, format_generation, digest
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (ledger_id, table_name) DO UPDATE SET
                    format_generation = excluded.format_generation,
                    digest = excluded.digest",
                params![
                    ledger_id,
                    table.name(),
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                    laid.digest.as_slice()
                ],
            )?;
        }
        families.push(Kept { placed, laid });
    }
    work.rows_ns = nanos_since(writing);
    count_work(work);
    Ok(Written {
        revision: next_revision,
        root: Some(digest_root),
        families,
        unstamped: UnstampedRows::of(projection),
        as_opened: None,
    })
}

/// An index as a column value, refusing a ledger too long to number.
fn ordinal(at: usize) -> Result<i64, EffectJournalError> {
    i64::try_from(at).map_err(|_| EffectJournalError::Corrupt)
}

/// The columns a served row occupies, in the same pairing enforced by the
/// table checks and by `read_repairable`.
type ServedValues<'a> = (
    Option<&'a str>,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<i64>,
    bool,
    Option<&'a str>,
);

fn served_values(row: &ServedRow) -> ServedValues<'_> {
    let (renderer, inline, check_run, check_address, check_delivery) = match &row.answer {
        ServedAnswer::Inline(held) => (None, Some(held.as_str()), None, None, None),
        ServedAnswer::Check(about) => (
            Some(CHECK_RENDERER),
            None,
            Some(about.run.as_str()),
            Some(about.address.as_str()),
            about.delivery.as_deref(),
        ),
    };
    (
        row.caller.as_ref().map(Text::as_str),
        row.request.as_str(),
        row.fingerprint.as_ref().map(Text::as_str),
        renderer,
        inline,
        check_run,
        check_address,
        check_delivery,
        row.filed_ms,
        row.expired,
        row.verb.as_deref(),
    )
}

/// A JSON document column, NULL when the value is absent.
fn document<T: serde::Serialize>(value: Option<&T>) -> Result<Option<String>, EffectJournalError> {
    value
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| EffectJournalError::Corrupt)
}

/// One child list under the parent at `parent`, each entry at its place.
fn insert_children(
    connection: &Connection,
    sql: &str,
    ledger_id: &str,
    parent: i64,
    entries: &[String],
) -> Result<u64, EffectJournalError> {
    for (which, entry) in entries.iter().enumerate() {
        put(
            connection,
            sql,
            params![ledger_id, parent, ordinal(which)?, entry],
        )?;
    }
    Ok(entries.len() as u64)
}

/// Insert row `at` of a family's table at `place`, with every child row it
/// holds. Answers how many rows went in.
fn insert_row(
    connection: &Connection,
    ledger_id: &str,
    projection: &LedgerProjectionV1,
    family: Family,
    at: usize,
    place: i64,
) -> Result<u64, EffectJournalError> {
    match family {
        Family::Runs => {
            let row = &projection.runs[at];
            put(
                connection,
                "INSERT INTO ledger_runs (
                    ledger_id, ordinal, id, name, created_ms, summary, coordinator, handover,
                    project, folded, room
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    ledger_id,
                    place,
                    row.id,
                    row.name.as_str(),
                    row.created_ms,
                    document(row.summary.as_ref())?,
                    document(row.coordinator.as_ref())?,
                    document(row.handover.as_ref())?,
                    document(row.project.as_ref())?,
                    document(row.folded.as_ref())?,
                    document(row.room.as_ref())?,
                ],
            )?;
            let Some(auto) = &row.auto else {
                return Ok(1);
            };
            put(
                connection,
                "INSERT INTO ledger_run_autos (
                    ledger_id, run_ordinal, max, agent, team, pane, armed_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    ledger_id,
                    place,
                    i64::from(auto.max),
                    auto.agent,
                    auto.team,
                    auto.pane,
                    auto.armed_ms
                ],
            )?;
            Ok(2)
        }
        Family::Tasks => {
            let row = &projection.tasks[at];
            put(
                connection,
                "INSERT INTO ledger_tasks (
                    ledger_id, ordinal, run, id, spec, title, parent, status,
                    result, failures, created_ms, result_author, closed
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.id,
                    row.spec.as_str(),
                    row.title.as_str(),
                    row.parent,
                    word(&row.status)?,
                    row.result.as_str(),
                    i64::from(row.failures),
                    row.created_ms,
                    document(row.result_author.as_ref())?,
                    document(row.closed.as_ref())?,
                ],
            )?;
            Ok(1 + insert_children(
                connection,
                "INSERT INTO ledger_task_deps (ledger_id, task_ordinal, ordinal, dep)
                 VALUES (?1, ?2, ?3, ?4)",
                ledger_id,
                place,
                &row.deps,
            )?)
        }
        Family::Gates => {
            let row = &projection.gates[at];
            put(
                connection,
                "INSERT INTO ledger_gates (
                    ledger_id, ordinal, run, id, task, question, status,
                    resolution, created_ms, resolved_ms, held_for
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.id,
                    row.task,
                    row.question.as_str(),
                    word(&row.status)?,
                    row.resolution.as_str(),
                    row.created_ms,
                    row.resolved_ms,
                    row.held_for,
                ],
            )?;
            for (which, choice) in row.options.iter().enumerate() {
                put(
                    connection,
                    "INSERT INTO ledger_gate_options (ledger_id, gate_ordinal, ordinal, choice)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![ledger_id, place, ordinal(which)?, choice.as_str()],
                )?;
            }
            Ok(1 + row.options.len() as u64)
        }
        Family::Attachments => {
            let row = &projection.attachments[at];
            put(
                connection,
                "INSERT INTO ledger_attachments (
                    ledger_id, ordinal, run, dispatch, home, worker, state,
                    to_home, acked_seq, imported_seq, created_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.dispatch,
                    row.home,
                    row.worker,
                    word(&row.state)?,
                    serde_json::to_string(&row.to_home).map_err(|_| EffectJournalError::Corrupt)?,
                    row.acked_seq,
                    row.imported_seq,
                    row.created_ms,
                ],
            )?;
            Ok(1)
        }
        Family::Dispatches => {
            let row = &projection.dispatches[at];
            put(
                connection,
                "INSERT INTO ledger_dispatches (
                    ledger_id, ordinal, run, id, task, worker, started_ms,
                    ended_ms, succeeded, retry_of, remote, source, session_history
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.id,
                    row.task,
                    row.worker,
                    row.started_ms,
                    row.ended_ms,
                    row.succeeded,
                    row.retry_of,
                    document(row.remote.as_ref())?,
                    row.source,
                    document(row.session_history.as_ref())?,
                ],
            )?;
            Ok(1)
        }
        Family::Workers => {
            let row = &projection.workers[at];
            put(
                connection,
                "INSERT INTO ledger_workers (
                    ledger_id, ordinal, run, id, team, agent, pane, state,
                    started_ms, dispatch, model, effort, session, ready_by_ms,
                    hook_unreachable_since_ms, pane_missing_since_ms,
                    taken_over, checkout, quiet_at, archive, started_by, adopted_by,
                    on_quota_wall, quota_wait, exit_unconfirmed, in_worktree,
                    written_superseded
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.id,
                    row.team,
                    row.agent,
                    row.pane,
                    word(&row.state)?,
                    row.started_ms,
                    row.dispatch,
                    row.model,
                    row.effort,
                    document(row.session.as_ref())?,
                    row.ready_by_ms,
                    row.hook_unreachable_since_ms,
                    row.pane_missing_since_ms,
                    row.taken_over,
                    row.checkout,
                    row.quiet_at,
                    row.archive.as_ref().map(Text::as_str),
                    row.started_by,
                    row.adopted_by.map(i64::from),
                    document(row.on_quota_wall.as_ref())?,
                    row.quota_wait,
                    document(row.exit_unconfirmed.as_ref())?,
                    row.in_worktree,
                    row.written_superseded,
                ],
            )?;
            Ok(1)
        }
        Family::Messages => {
            let row = &projection.messages[at];
            put(
                connection,
                "INSERT INTO ledger_messages (
                    ledger_id, ordinal, run, id, sender, recipient, kind, body,
                    subject, priority, payload, thread, task, dispatch,
                    author_seat, from_run, room, created_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                           ?15, ?16, ?17, ?18)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.id,
                    row.from,
                    row.to,
                    word(&row.kind)?,
                    row.body.as_str(),
                    row.subject.as_str(),
                    word(&row.priority)?,
                    row.payload.as_str(),
                    row.thread,
                    row.task,
                    row.dispatch,
                    row.author_seat,
                    row.from_run,
                    row.room,
                    row.created_ms,
                ],
            )?;
            Ok(1)
        }
        Family::Inboxes => {
            let row = &projection.inboxes[at];
            put(
                connection,
                "INSERT INTO ledger_inboxes (
                    ledger_id, ordinal, run, address, open_delivery,
                    open_holder, open_opened_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.address,
                    row.open.as_ref().map(|open| open.id.as_str()),
                    row.open.as_ref().and_then(|open| open.holder.as_deref()),
                    row.open.as_ref().and_then(|open| open.opened_ms)
                ],
            )?;
            let pending = insert_children(
                connection,
                "INSERT INTO ledger_inbox_pending (
                    ledger_id, inbox_ordinal, ordinal, message
                 ) VALUES (?1, ?2, ?3, ?4)",
                ledger_id,
                place,
                &row.pending,
            )?;
            let leased = match &row.open {
                Some(open) => insert_children(
                    connection,
                    "INSERT INTO ledger_inbox_open_messages (
                        ledger_id, inbox_ordinal, ordinal, message
                     ) VALUES (?1, ?2, ?3, ?4)",
                    ledger_id,
                    place,
                    &open.messages,
                )?,
                None => 0,
            };
            Ok(1 + pending + leased)
        }
        Family::Bound => {
            let row = &projection.bound[at];
            put(
                connection,
                "INSERT INTO ledger_bound (ledger_id, ordinal, caller, run)
                 VALUES (?1, ?2, ?3, ?4)",
                params![ledger_id, place, row.caller.as_str(), row.run],
            )?;
            Ok(1)
        }
        Family::Served => {
            let row = &projection.served[at];
            let (
                caller,
                request,
                fingerprint,
                renderer,
                inline,
                check_run,
                check_address,
                check_delivery,
                filed_ms,
                expired,
                verb,
            ) = served_values(row);
            put(
                connection,
                "INSERT INTO ledger_served (
                    ledger_id, ordinal, caller, request, fingerprint, renderer,
                    inline, check_run, check_address, check_delivery, filed_ms,
                    expired, verb
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    ledger_id,
                    place,
                    caller,
                    request,
                    fingerprint,
                    renderer,
                    inline,
                    check_run,
                    check_address,
                    check_delivery,
                    filed_ms,
                    expired,
                    verb,
                ],
            )?;
            /* The receipt's own column digest, as generation one kept it:
             * a window from before generation two reconciles receipts by
             * it, so it stays true for every receipt written here. */
            put(
                connection,
                "INSERT INTO ledger_served_digests (ledger_id, ordinal, digest)
                 VALUES (?1, ?2, ?3)",
                params![ledger_id, place, served_row_digest(row).as_slice()],
            )?;
            let answered = match &row.answer {
                ServedAnswer::Inline(_) => 0,
                ServedAnswer::Check(about) => insert_children(
                    connection,
                    "INSERT INTO ledger_served_messages (
                        ledger_id, served_ordinal, ordinal, message
                     ) VALUES (?1, ?2, ?3, ?4)",
                    ledger_id,
                    place,
                    &about.messages,
                )?,
            };
            Ok(1 + answered)
        }
        Family::Acked => {
            let row = &projection.acked[at];
            put(
                connection,
                "INSERT INTO ledger_acked (
                    ledger_id, ordinal, run, address, delivery, holds_messages,
                    seq, current
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    ledger_id,
                    place,
                    row.run,
                    row.address,
                    row.delivery,
                    row.messages.is_some(),
                    i64::from(row.seq),
                    row.current,
                ],
            )?;
            Ok(1 + insert_children(
                connection,
                "INSERT INTO ledger_acked_messages (
                    ledger_id, acked_ordinal, ordinal, message
                 ) VALUES (?1, ?2, ?3, ?4)",
                ledger_id,
                place,
                row.messages.as_deref().unwrap_or_default(),
            )?)
        }
    }
}

/// Whether a family's rows sit on disk where `laid` puts them, ordinal for
/// ordinal — asked of rows this window did not see written: as a store
/// opens, and by a write with no memory of them.
fn placed(
    connection: &Connection,
    ledger_id: &str,
    family: Family,
    laid: &Laid,
) -> Result<bool, EffectJournalError> {
    let mut expected = Vec::new();
    for (at, segment) in laid.segments.iter().enumerate() {
        let base = laid.layout.base(at)?;
        for row in 0..segment.rows.len() {
            expected.push(base + ordinal(row)?);
        }
    }
    let mut found = Vec::with_capacity(expected.len());
    each(
        connection,
        &format!(
            "SELECT ordinal FROM {} WHERE ledger_id = ?1 ORDER BY ordinal",
            family.table().name()
        ),
        ledger_id,
        |row| {
            found.push(row.get::<_, i64>(0)?);
            Ok(())
        },
    )?;
    Ok(found == expected)
}

/// The word serde writes an enum as, which is the word the column holds.
///
/// Taken from the type's own `Serialize` rather than from a match written
/// here: a spelling written twice is a spelling that can disagree with itself,
/// and the file has to keep meaning what the projection meant.
fn word<T: serde::Serialize>(value: &T) -> Result<String, EffectJournalError> {
    match serde_json::to_value(value).map_err(|_| EffectJournalError::Corrupt)? {
        serde_json::Value::String(held) => Ok(held),
        _ => Err(EffectJournalError::Corrupt),
    }
}

/// The value a word names, refusing a word this window does not know.
fn from_word<T: serde::de::DeserializeOwned>(held: &str) -> Result<T, EffectJournalError> {
    serde_json::from_value(serde_json::Value::String(held.to_string()))
        .map_err(|_| EffectJournalError::Corrupt)
}

/// Every child list of one table, gathered by the parent it belongs to.
///
/// One statement rather than one per parent: a query per row is how a load
/// becomes quadratic in the thing that grows, which the ledger's own rules
/// learned the hard way.
///
/// The `ORDER BY` here cannot be caught failing today: every child table is
/// keyed by `(ledger_id, parent, ordinal)`, so the index SQLite reaches for
/// already hands the rows back in that order and dropping the clause changes
/// nothing observable. It stays because the order is the CONTRACT and not a
/// side effect of which index a planner picked this year.
fn children(
    connection: &Connection,
    table: &str,
    parent: &str,
    held_column: &str,
    ledger_id: &str,
) -> Result<std::collections::HashMap<i64, Vec<String>>, EffectJournalError> {
    let mut held: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
    let mut statement = connection
        .prepare(&format!(
            "SELECT {parent}, {held_column} FROM {table}
              WHERE ledger_id = ?1 ORDER BY {parent}, ordinal"
        ))
        .map_err(|_| EffectJournalError::Database)?;
    let mut rows = statement
        .query([ledger_id])
        .map_err(|_| EffectJournalError::Database)?;
    while let Some(row) = rows.next().map_err(|_| EffectJournalError::Database)? {
        let at: i64 = row.get(0).map_err(|_| EffectJournalError::Corrupt)?;
        let one: String = row.get(1).map_err(|_| EffectJournalError::Corrupt)?;
        held.entry(at).or_default().push(one);
    }
    Ok(held)
}

/// Which revision the tables are at, without reading them.
///
/// The owner actor asks this before every request to learn whether anything
/// but itself has moved the ledger. Reading the whole thing to answer a
/// yes-or-no question would make that check cost the size of the ledger — the
/// same mistake the boot rules made twice, one screen further in.
pub fn head_revision(
    connection: &Connection,
    ledger_id: &str,
) -> Result<Option<u64>, EffectJournalError> {
    connection
        .query_row(
            "SELECT revision FROM orchestration_ledger_heads WHERE ledger_id = ?1",
            [ledger_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|_| EffectJournalError::Database)?
        .map(from_sql_u64)
        .transpose()
}

/// The digest the legacy import stamped on this head, when one was.
pub fn legacy_digest(
    connection: &Connection,
    ledger_id: &str,
) -> Result<Option<String>, EffectJournalError> {
    connection
        .query_row(
            "SELECT legacy_digest FROM orchestration_ledger_heads WHERE ledger_id = ?1",
            [ledger_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| EffectJournalError::Database)
        .map(Option::flatten)
}

/// Stamp the digest of the legacy source this head was imported from.
///
/// Written once, by the import, in the same transaction as the rows — a head
/// that exists without it was born fresh, and that absence is data.
pub fn stamp_legacy_digest(
    connection: &Connection,
    ledger_id: &str,
    legacy_digest: &str,
) -> Result<(), EffectJournalError> {
    let changed = connection
        .execute(
            "UPDATE orchestration_ledger_heads SET legacy_digest = ?1 WHERE ledger_id = ?2",
            rusqlite::params![legacy_digest, ledger_id],
        )
        .map_err(|_| EffectJournalError::Database)?;
    if changed != 1 {
        return Err(EffectJournalError::RevisionMismatch);
    }
    Ok(())
}

/// Read one ledger back, in the order it was written.
///
/// The head says which revision this is and how much prose it was carrying;
/// the rows are gathered `ORDER BY ordinal` so what comes back is the ledger
/// that went in rather than one that merely holds the same facts. A head whose
/// `bytes_held` disagrees with the rows is refused: the number is a
/// convenience for deciding what fits, and a convenience that can lie is worse
/// than no convenience at all.
pub fn read(
    connection: &Connection,
    ledger_id: &str,
    schema: u32,
) -> Result<Option<Held>, EffectJournalError> {
    let held = read_repairable(connection, ledger_id, schema)?;
    if held.as_ref().is_some_and(|held| !held.bytes_match) {
        return Err(EffectJournalError::Corrupt);
    }
    Ok(held)
}

/// Verify every ledger head once while a current-schema store opens, and
/// answer what each ledger's rows are — the memory its first write starts
/// from ([`WrittenLedgers`], t-82988).
///
/// Current-schema open calls this after replaying additive DDL. The repairable
/// reader deliberately leaves its byte-count decision to runtime boot, but its
/// per-table digests still distinguish a newly introduced table (no stored
/// digest) from a populated table that disappeared (stored digest mismatch),
/// and the independent head root preserves that witness if the digest table
/// itself disappeared. Keeping this scan at open avoids reserializing the full
/// projection on every runtime read. The row digests it makes here are compared
/// with what the first write finds, and that write digests only what moved once
/// the runtime has said which lists hold these rows
/// ([`WrittenLedgers::adopt_lists`], t-85378).
pub(crate) fn require_current_table_integrity(
    connection: &Connection,
    schema: u32,
) -> Result<Vec<(String, Written)>, EffectJournalError> {
    let mut statement = connection
        .prepare(
            "SELECT ledger_id, table_digest_format_generation, table_digest_root
               FROM orchestration_ledger_heads ORDER BY ledger_id",
        )
        .map_err(|_| EffectJournalError::Database)?;
    let ledger_heads = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
            ))
        })
        .map_err(|_| EffectJournalError::Database)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| EffectJournalError::Database)?;
    let mut found = Vec::with_capacity(ledger_heads.len());
    for (ledger_id, root_generation, stored_root) in ledger_heads {
        let stored_root = StoredTableDigestRoot::from_sql(root_generation, stored_root)?;
        let held = read_existing_repairable(connection, &ledger_id, schema)?;
        // An open is not a write: what it digests is not counted as one.
        let mut work = WriteWork::ZERO;
        let laid = Family::ALL
            .into_iter()
            .map(|family| lay_out(family, &held.projection, None, None, None, &mut work))
            .collect::<Result<Vec<_>, _>>()?;
        let mut expected = [[0; TABLE_DIGEST_BYTES]; FAMILY_COUNT];
        for (digest, laid) in expected.iter_mut().zip(&laid) {
            *digest = laid.digest;
        }
        let expected_root = digest_rows(&expected);
        let mut first_generation = FirstGeneration {
            projection: &held.projection,
            digests: None,
        };
        let refused = match stored_root {
            StoredTableDigestRoot::Current(root) => root != expected_root,
            StoredTableDigestRoot::Previous(root) => {
                root != digest_rows(&first_generation.digests()?)
            }
            StoredTableDigestRoot::Missing | StoredTableDigestRoot::Stale => false,
        };
        if refused {
            return Err(EffectJournalError::Corrupt);
        }
        require_table_integrity(connection, &ledger_id, &expected, &mut first_generation)?;

        /* A root of generation one has just been checked, so it is replaced
         * the way a missing one is seeded: with the root of the rows read. */
        let replacement: Option<(Option<i64>, Option<&[u8]>)> = match stored_root {
            StoredTableDigestRoot::Missing | StoredTableDigestRoot::Previous(_) => Some((
                Some(i64::from(TABLE_DIGEST_FORMAT_GENERATION)),
                Some(expected_root.as_slice()),
            )),
            StoredTableDigestRoot::Stale => Some((None, None)),
            StoredTableDigestRoot::Current(_) => None,
        };
        if let Some((format_generation, root)) = replacement {
            let changed = connection
                .execute(
                    "UPDATE orchestration_ledger_heads SET
                        table_digest_format_generation = ?1, table_digest_root = ?2
                      WHERE ledger_id = ?3",
                    params![format_generation, root, ledger_id],
                )
                .map_err(|_| EffectJournalError::Database)?;
            if changed != 1 {
                return Err(EffectJournalError::Database);
            }
        }
        let mut families = Vec::with_capacity(FAMILY_COUNT);
        for (family, laid) in Family::ALL.into_iter().zip(laid) {
            families.push(Kept {
                placed: placed(connection, &ledger_id, family, &laid)?,
                laid,
            });
        }
        found.push((
            ledger_id,
            Written {
                revision: held.revision,
                root: (stored_root != StoredTableDigestRoot::Stale).then_some(expected_root),
                families,
                unstamped: UnstampedRows::of(&held.projection),
                as_opened: Some(held.projection),
            },
        ));
    }
    Ok(found)
}

/// Read rows even when only the head's derived byte count is stale.
///
/// This is not a relaxed journal read: callers still receive `bytes_match`
/// and must validate the full projection before rewriting it. It exists for
/// boot recovery of a pre-retention receipt whose acknowledgement generation
/// never landed. Every ordinary journal path continues through [`read`] and
/// fails closed on a mismatch.
pub fn read_repairable(
    connection: &Connection,
    ledger_id: &str,
    schema: u32,
) -> Result<Option<Held>, EffectJournalError> {
    let head = stored_ledger_head(connection, ledger_id)
        .optional()
        .map_err(|_| EffectJournalError::Database)?;
    head.map(|head| read_repairable_from_head(connection, ledger_id, schema, head))
        .transpose()
}

fn stored_ledger_head(
    connection: &Connection,
    ledger_id: &str,
) -> rusqlite::Result<StoredLedgerHead> {
    connection.query_row(
        "SELECT revision, next_id, bytes_held, updated_at_ms,
                retention_days, swept_at_ms, verb_tallies
           FROM orchestration_ledger_heads
          WHERE ledger_id = ?1",
        [ledger_id],
        |row| {
            Ok(StoredLedgerHead {
                revision: row.get(0)?,
                next_id: row.get(1)?,
                bytes: row.get(2)?,
                updated_at_ms: row.get(3)?,
                retention_days: row.get(4)?,
                swept_at_ms: row.get(5)?,
                verb_tallies: row.get(6)?,
            })
        },
    )
}

fn read_existing_repairable(
    connection: &Connection,
    ledger_id: &str,
    schema: u32,
) -> Result<Held, EffectJournalError> {
    let head =
        stored_ledger_head(connection, ledger_id).map_err(|_| EffectJournalError::Database)?;
    read_repairable_from_head(connection, ledger_id, schema, head)
}

fn read_repairable_from_head(
    connection: &Connection,
    ledger_id: &str,
    schema: u32,
    head: StoredLedgerHead,
) -> Result<Held, EffectJournalError> {
    let StoredLedgerHead {
        revision,
        next_id,
        bytes,
        updated_at_ms,
        retention_days,
        swept_at_ms,
        verb_tallies,
    } = head;
    /* A head written before the tallies were kept holds NULL — nothing
     * counted, not a corrupt count. A document this window cannot read is
     * refused, as every other column is. */
    let verb_tallies: Vec<VerbTally> = match verb_tallies {
        Some(held) => serde_json::from_str(&held).map_err(|_| EffectJournalError::Corrupt)?,
        None => Vec::new(),
    };

    let deps = children(
        connection,
        "ledger_task_deps",
        "task_ordinal",
        "dep",
        ledger_id,
    )?;
    let choices = children(
        connection,
        "ledger_gate_options",
        "gate_ordinal",
        "choice",
        ledger_id,
    )?;
    let pending = children(
        connection,
        "ledger_inbox_pending",
        "inbox_ordinal",
        "message",
        ledger_id,
    )?;
    let leased = children(
        connection,
        "ledger_inbox_open_messages",
        "inbox_ordinal",
        "message",
        ledger_id,
    )?;
    let answered = children(
        connection,
        "ledger_served_messages",
        "served_ordinal",
        "message",
        ledger_id,
    )?;
    let spent = children(
        connection,
        "ledger_acked_messages",
        "acked_ordinal",
        "message",
        ledger_id,
    )?;

    let mut autos: std::collections::HashMap<i64, Auto> = std::collections::HashMap::new();
    each(
        connection,
        "SELECT run_ordinal, max, agent, team, pane, armed_ms FROM ledger_run_autos
          WHERE ledger_id = ?1",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            autos.insert(
                at,
                Auto {
                    max: row.get::<_, i64>(1)?.try_into().unwrap_or(u32::MAX),
                    agent: row.get(2)?,
                    team: row.get(3)?,
                    pane: row.get(4)?,
                    armed_ms: row.get(5)?,
                },
            );
            Ok(())
        },
    )?;

    let mut runs = Vec::new();
    each(
        connection,
        "SELECT ordinal, id, name, created_ms, summary, coordinator, handover, project, folded,
                room
           FROM ledger_runs WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            // A seat that will not parse is a corrupt row for the summary's
            // reason: read as `None` it would say the run has no coordinator,
            // and the next `run-use` would sit in a chair somebody holds.
            let coordinator = row
                .get::<_, Option<String>>(5)?
                .map(|held| serde_json::from_str::<CoordinatorSeat>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            /* A summary that will not parse is a CORRUPT row, not a run with
             * no summary. Read as `None` it would say "this run never had its
             * rows taken", and the rows are gone either way — so the reader
             * would be handing back a run that quietly lost a month of
             * history and looks like it never had one. */
            let summary = row
                .get::<_, Option<String>>(4)?
                .map(|held| serde_json::from_str::<RunSummary>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            // A policy that will not parse is a corrupt row for the seat's
            // reason: read as `None` it would say nobody armed a handover,
            // and the next wall would be news alone.
            let handover = row
                .get::<_, Option<String>>(6)?
                .map(|held| serde_json::from_str::<HandoverPolicy>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            // A project that will not parse is a corrupt row for the seat's
            // reason: read as `None` it would say the run's project was never
            // written down, and the window would infer one over the pane's.
            let project = row
                .get::<_, Option<String>>(7)?
                .map(|held| serde_json::from_str::<RunProject>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            // A fold record that will not parse is a corrupt row for the
            // summary's reason: read as `None` it would say this run never
            // folded a letter, and the letters are gone either way.
            let folded = row
                .get::<_, Option<String>>(8)?
                .map(|held| serde_json::from_str::<FoldedMail>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            // A room mark that will not parse is a corrupt row for the seat's
            // reason: read as `None` it would turn a room into an ordinary
            // run, where a leader-shaped pane signs as the operator.
            let room = row
                .get::<_, Option<String>>(9)?
                .map(|held| serde_json::from_str::<RoomMark>(&held))
                .transpose()
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            runs.push(RunRow {
                id: row.get(1)?,
                name: Text::from(row.get::<_, String>(2)?),
                created_ms: row.get(3)?,
                auto: autos.remove(&at),
                summary,
                coordinator,
                handover,
                project,
                folded,
                room,
            });
            Ok(())
        },
    )?;

    let mut tasks = Vec::new();
    let mut task_words = Vec::new();
    each(
        connection,
        "SELECT ordinal, run, id, spec, title, parent, status, result, failures, created_ms,
                result_author, closed
           FROM ledger_tasks WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            task_words.push(row.get::<_, String>(6)?);
            tasks.push((
                at,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
            ));
            Ok(())
        },
    )?;
    let tasks = tasks
        .into_iter()
        .zip(task_words)
        .map(
            |(
                (at, run, id, spec, title, parent, result, failures, created_ms, author, closed),
                status,
            )| {
                Ok(TaskRow {
                    run,
                    id,
                    spec: Text::from(spec),
                    title: Text::from(title),
                    deps: deps.get(&at).cloned().unwrap_or_default(),
                    parent,
                    status: from_word(&status)?,
                    result: Text::from(result),
                    failures: u32::try_from(failures).map_err(|_| EffectJournalError::Corrupt)?,
                    created_ms,
                    // A word this window does not know is refused, not
                    // guessed at — the same door the status column has.
                    result_author: author
                        .as_deref()
                        .map(serde_json::from_str::<ResultAuthor>)
                        .transpose()
                        .map_err(|_| EffectJournalError::Corrupt)?,
                    closed: closed
                        .as_deref()
                        .map(serde_json::from_str::<Closure>)
                        .transpose()
                        .map_err(|_| EffectJournalError::Corrupt)?,
                })
            },
        )
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut gates = Vec::new();
    let mut gate_words = Vec::new();
    each(
        connection,
        "SELECT ordinal, run, id, task, question, status, resolution, created_ms, resolved_ms,
                held_for
           FROM ledger_gates WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            gate_words.push(row.get::<_, String>(5)?);
            gates.push((
                at,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ));
            Ok(())
        },
    )?;
    let gates = gates
        .into_iter()
        .zip(gate_words)
        .map(
            |(
                (at, run, id, task, question, resolution, created_ms, resolved_ms, held_for),
                status,
            )| {
                Ok(GateRow {
                    run,
                    id,
                    task,
                    question: Text::from(question),
                    options: choices
                        .get(&at)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(Text::from)
                        .collect(),
                    status: from_word(&status)?,
                    resolution: Text::from(resolution),
                    created_ms,
                    resolved_ms,
                    held_for,
                })
            },
        )
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut dispatches = Vec::new();
    each(
        connection,
        "SELECT run, id, task, worker, started_ms, ended_ms, succeeded, retry_of, remote, source, session_history
           FROM ledger_dispatches WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            dispatches.push((
                DispatchRow {
                    run: row.get(0)?,
                    id: row.get(1)?,
                    task: row.get(2)?,
                    worker: row.get(3)?,
                    started_ms: row.get(4)?,
                    ended_ms: row.get(5)?,
                    succeeded: row.get(6)?,
                    retry_of: row.get(7)?,
                    remote: None,
                    source: row.get(9)?,
                    session_history: None,
                },
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(10)?,
            ));
            Ok(())
        },
    )?;
    let dispatches = dispatches
        .into_iter()
        .map(|(mut row, seat, history)| {
            row.remote = seat
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| EffectJournalError::Corrupt)?;
            row.session_history = history
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| EffectJournalError::Corrupt)?;
            Ok(row)
        })
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut attachments = Vec::new();
    let mut attachment_words = Vec::new();
    each(
        connection,
        "SELECT run, dispatch, home, worker, state, to_home, acked_seq, imported_seq,
                created_ms
           FROM ledger_attachments WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            attachment_words.push((row.get::<_, String>(4)?, row.get::<_, String>(5)?));
            attachments.push((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
            ));
            Ok(())
        },
    )?;
    let attachments = attachments
        .into_iter()
        .zip(attachment_words)
        .map(
            |((run, dispatch, home, worker, acked_seq, imported_seq, created_ms), held)| {
                let (state, queue) = held;
                Ok(AttachmentRow {
                    run,
                    dispatch,
                    home,
                    worker,
                    state: from_word(&state)?,
                    to_home: serde_json::from_str(&queue)
                        .map_err(|_| EffectJournalError::Corrupt)?,
                    acked_seq,
                    imported_seq,
                    created_ms,
                })
            },
        )
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut workers = Vec::new();
    let mut worker_words = Vec::new();
    each(
        connection,
        "SELECT run, id, team, agent, pane, state, started_ms, dispatch, model, effort,
                session, ready_by_ms, hook_unreachable_since_ms,
                pane_missing_since_ms, taken_over, checkout, quiet_at, archive,
                started_by, adopted_by, on_quota_wall, quota_wait, exit_unconfirmed,
                in_worktree, written_superseded
           FROM ledger_workers WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            worker_words.push(row.get::<_, String>(5)?);
            workers.push((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
                (
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(24)?,
                ),
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, bool>(14)?,
                row.get::<_, Option<String>>(15)?,
                row.get::<_, Option<i64>>(16)?,
                row.get::<_, Option<String>>(17)?,
                (
                    row.get::<_, Option<String>>(18)?,
                    row.get::<_, Option<i64>>(19)?,
                    row.get::<_, Option<String>>(20)?,
                    row.get::<_, bool>(21)?,
                    row.get::<_, Option<String>>(22)?,
                    row.get::<_, bool>(23)?,
                ),
            ));
            Ok(())
        },
    )?;
    let workers = workers
        .into_iter()
        .zip(worker_words)
        .map(
            |(
                (
                    run,
                    id,
                    team,
                    agent,
                    pane,
                    started_ms,
                    dispatch,
                    tuned,
                    session,
                    ready_by_ms,
                    hook_unreachable_since_ms,
                    pane_missing_since_ms,
                    taken_over,
                    checkout,
                    quiet_at,
                    archive,
                    lineage,
                ),
                state,
            )| {
                let (
                    started_by,
                    adopted_by,
                    on_quota_wall,
                    quota_wait,
                    exit_unconfirmed,
                    in_worktree,
                ) = lineage;
                /* A generation is a small positive count; a value SQLite hands
                 * back that a `u32` cannot hold was not written by this store. */
                let adopted_by = adopted_by
                    .map(u32::try_from)
                    .transpose()
                    .map_err(|_| EffectJournalError::Corrupt)?;
                // An alternative that will not parse is a corrupt row, for
                // the session's reason.
                let on_quota_wall = on_quota_wall
                    .as_deref()
                    .map(serde_json::from_str::<Pinned>)
                    .transpose()
                    .map_err(|_| EffectJournalError::Corrupt)?;
                // And a hold that will not parse, for the same reason.
                let exit_unconfirmed = exit_unconfirmed
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|_| EffectJournalError::Corrupt)?;
                Ok(WorkerRow {
                    run,
                    id,
                    team,
                    agent,
                    pane,
                    state: from_word(&state)?,
                    started_ms,
                    dispatch,
                    model: tuned.0,
                    effort: tuned.1,
                    written_superseded: tuned.2,
                    session: session
                        .as_deref()
                        .map(serde_json::from_str)
                        .transpose()
                        .map_err(|_| EffectJournalError::Corrupt)?,
                    ready_by_ms,
                    hook_unreachable_since_ms,
                    pane_missing_since_ms,
                    taken_over,
                    checkout,
                    in_worktree,
                    quiet_at,
                    archive: archive.map(Text::from),
                    started_by,
                    adopted_by,
                    on_quota_wall,
                    quota_wait,
                    exit_unconfirmed,
                })
            },
        )
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut messages = Vec::new();
    let mut message_words = Vec::new();
    each(
        connection,
        "SELECT run, id, sender, recipient, kind, body, subject, priority, payload,
                thread, task, dispatch, author_seat, from_run, created_ms, room
           FROM ledger_messages WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            message_words.push((row.get::<_, String>(4)?, row.get::<_, String>(7)?));
            messages.push((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(5)?,
                (row.get::<_, String>(6)?, row.get::<_, String>(8)?),
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                (
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(15)?,
                ),
                row.get::<_, i64>(14)?,
            ));
            Ok(())
        },
    )?;
    let messages = messages
        .into_iter()
        .zip(message_words)
        .map(
            |(
                (
                    run,
                    id,
                    from,
                    to,
                    body,
                    (subject, payload),
                    thread,
                    task,
                    dispatch,
                    (author_seat, from_run, room),
                    created_ms,
                ),
                (kind, priority),
            )| {
                Ok(MessageRow {
                    run,
                    id,
                    from,
                    to,
                    kind: from_word(&kind)?,
                    body: Text::from(body),
                    subject: Text::from(subject),
                    priority: from_word(&priority)?,
                    payload: Text::from(payload),
                    thread,
                    task,
                    dispatch,
                    author_seat,
                    from_run,
                    room,
                    created_ms,
                })
            },
        )
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let mut inboxes = Vec::new();
    each(
        connection,
        "SELECT ordinal, run, address, open_delivery, open_holder, open_opened_ms
           FROM ledger_inboxes WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            let delivery: Option<String> = row.get(3)?;
            let holder: Option<String> = row.get(4)?;
            let opened_ms: Option<i64> = row.get(5)?;
            inboxes.push(InboxRow {
                run: row.get(1)?,
                address: row.get(2)?,
                pending: pending.get(&at).cloned().unwrap_or_default(),
                open: delivery.map(|id| Delivery {
                    id,
                    messages: leased.get(&at).cloned().unwrap_or_default(),
                    holder,
                    opened_ms,
                }),
            });
            Ok(())
        },
    )?;

    let mut bound = Vec::new();
    each(
        connection,
        "SELECT caller, run FROM ledger_bound WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            bound.push(BoundRow {
                caller: Text::from(row.get::<_, String>(0)?),
                run: row.get(1)?,
            });
            Ok(())
        },
    )?;

    let mut served_raw = Vec::new();
    each(
        connection,
        "SELECT ordinal, caller, request, fingerprint, renderer, inline,
                check_run, check_address, check_delivery, filed_ms, expired, verb
           FROM ledger_served WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            served_raw.push((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, bool>(10)?,
                row.get::<_, Option<String>>(11)?,
            ));
            Ok(())
        },
    )?;
    let mut served = Vec::with_capacity(served_raw.len());
    for (
        at,
        caller,
        request,
        fingerprint,
        renderer,
        inline,
        run,
        address,
        delivery,
        filed_ms,
        expired,
        verb,
    ) in served_raw
    {
        let answer = match (renderer.as_deref(), inline, run, address) {
            (None, Some(held), None, None) => ServedAnswer::Inline(held),
            (Some(CHECK_RENDERER), None, Some(run), Some(address)) => {
                ServedAnswer::Check(CheckV1 {
                    run,
                    address,
                    delivery,
                    messages: answered.get(&at).cloned().unwrap_or_default(),
                })
            }
            _ => return Err(EffectJournalError::Corrupt),
        };
        served.push(ServedRow {
            caller: caller.map(Text::from),
            request: Text::from(request),
            answer,
            fingerprint: fingerprint.map(Text::from),
            verb,
            filed_ms,
            expired,
        });
    }

    let mut acked = Vec::new();
    each(
        connection,
        "SELECT ordinal, run, address, delivery, holds_messages, seq, current
           FROM ledger_acked WHERE ledger_id = ?1 ORDER BY ordinal",
        ledger_id,
        |row| {
            let at: i64 = row.get(0)?;
            let holds: bool = row.get(4)?;
            acked.push((
                at,
                holds,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(5)?,
                row.get::<_, bool>(6)?,
            ));
            Ok(())
        },
    )?;
    let acked = acked
        .into_iter()
        .map(|(at, holds, run, address, delivery, seq, current)| {
            Ok(AckedRow {
                run,
                address,
                delivery,
                messages: holds.then(|| spent.get(&at).cloned().unwrap_or_default()),
                seq: u32::try_from(seq).map_err(|_| EffectJournalError::Corrupt)?,
                current,
            })
        })
        .collect::<Result<Vec<_>, EffectJournalError>>()?;

    let projection = LedgerProjectionV1 {
        schema,
        next_id: from_sql_u64(next_id)?,
        runs,
        tasks,
        dispatches,
        workers,
        messages,
        inboxes,
        bound,
        served,
        acked,
        gates,
        attachments,
        retention_days: u32::try_from(retention_days).map_err(|_| EffectJournalError::Corrupt)?,
        swept_at_ms,
        verb_tallies,
    };
    let bytes_match = from_sql_u64(bytes)? == bytes_held(&projection);
    Ok(Held {
        revision: from_sql_u64(revision)?,
        projection,
        updated_at_ms,
        bytes_match,
    })
}

/// Walk one statement's rows, handing each to the caller.
///
/// The same three lines were about to be written eleven times.
fn each(
    connection: &Connection,
    sql: &str,
    ledger_id: &str,
    mut take: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<()>,
) -> Result<(), EffectJournalError> {
    let mut statement = connection
        .prepare(sql)
        .map_err(|_| EffectJournalError::Database)?;
    let mut rows = statement
        .query([ledger_id])
        .map_err(|_| EffectJournalError::Database)?;
    while let Some(row) = rows.next().map_err(|_| EffectJournalError::Database)? {
        take(row).map_err(|_| EffectJournalError::Corrupt)?;
    }
    Ok(())
}

/// A ledger whose first run holds `letters` letters to its coordinator,
/// every one read and acknowledged in batches of fifty, and whose second run
/// holds none — a long-lived run beside a fresh one (t-82988).
#[cfg(test)]
pub(crate) fn a_ledger_with_mail(letters: usize) -> zerocode_core::orchestration::Ledger {
    a_ledger_with_mail_of(letters, 500)
}

/// [`a_ledger_with_mail`], each letter's body `body_bytes` long.
#[cfg(test)]
pub(crate) fn a_ledger_with_mail_of(
    letters: usize,
    body_bytes: usize,
) -> zerocode_core::orchestration::Ledger {
    use zerocode_core::orchestration::{Ledger, MessageKind};
    const BATCH: usize = 50;
    let mut ledger = Ledger::new();
    let busy = ledger.create_run("busy", 1);
    ledger.create_run("quiet", 1);
    let mut rows = ledger.export();
    let address = format!("run:{busy}");
    let mut next = rows.next_id;
    let mut mint = |prefix: &str| {
        next += 1;
        format!("{prefix}{next}")
    };
    let mut batch = Vec::new();
    let mut seq = 0;
    for at in 0..letters {
        let id = mint("m-");
        rows.messages.push(MessageRow {
            run: busy.clone(),
            id: id.clone(),
            from: "worker:w-writer".to_string(),
            to: address.clone(),
            kind: MessageKind::Status,
            body: Text::from(format!("{at:0>body_bytes$}")),
            subject: Text::default(),
            priority: Default::default(),
            payload: Text::default(),
            thread: None,
            task: None,
            dispatch: None,
            author_seat: None,
            from_run: None,
            room: None,
            created_ms: 2,
        });
        batch.push(id);
        if batch.len() == BATCH || at + 1 == letters {
            rows.acked.push(AckedRow {
                run: busy.clone(),
                address: address.clone(),
                delivery: mint("d-"),
                messages: Some(std::mem::take(&mut batch)),
                seq,
                current: at + 1 == letters,
            });
            seq += 1;
        }
    }
    rows.inboxes.push(InboxRow {
        run: busy,
        address,
        pending: Vec::new(),
        open: None,
    });
    rows.next_id = next + 1;
    Ledger::rebuild(rows).expect("a ledger with mail")
}

/// [`a_ledger_with_mail_of`], with something in every table: in its second run
/// a seated coordinator, a task under a live worker that can sleep, a finished
/// attempt, a borrowed pane, a gate, a handover the last window was walking;
/// then a binding, a receipt, and a third run a sweep has compacted (t-85378).
/// A window restart has something to do with each of them.
#[cfg(test)]
pub(crate) fn a_ledger_with_every_table(
    letters: usize,
    body_bytes: usize,
) -> zerocode_core::orchestration::Ledger {
    use zerocode_core::orchestration::{CoordinatorSeat, Ledger, RunSummary};
    let mut rows = a_ledger_with_mail_of(letters, body_bytes).export();
    let quiet = rows.runs[1].id.clone();
    rows.runs[1].coordinator = Some(CoordinatorSeat {
        seat: "team-2/%1".to_string(),
        actor: None,
        generation: 1,
        since_ms: 2,
        vacated_ms: None,
        handover: None,
    });
    let task = |id: &str, status: &str| TaskRow {
        run: quiet.clone(),
        id: id.to_string(),
        spec: Text::from("something to do"),
        title: Text::from("something"),
        deps: Vec::new(),
        parent: None,
        status: serde_json::from_str(&format!("\"{status}\"")).expect("a status"),
        result: Text::default(),
        failures: 0,
        created_ms: 3,
        result_author: None,
        closed: None,
    };
    rows.tasks.push(task("t-asleep", "dispatched"));
    rows.tasks.push(task("t-done", "completed"));
    rows.tasks.push(task("t-gated", "blocked"));
    let dispatch = |id: &str, task: &str, worker: &str, ended_ms: Option<i64>| DispatchRow {
        run: quiet.clone(),
        id: id.to_string(),
        task: task.to_string(),
        worker: worker.to_string(),
        started_ms: 4,
        ended_ms,
        succeeded: ended_ms.map(|_| true),
        retry_of: None,
        source: None,
        session_history: None,
        remote: None,
    };
    rows.dispatches
        .push(dispatch("dp-asleep", "t-asleep", "w-asleep", None));
    rows.dispatches
        .push(dispatch("dp-done", "t-done", "w-done", Some(5)));
    let worker =
        |id: &str, state: &str, dispatch: Option<&str>, checkout: Option<&str>| WorkerRow {
            run: quiet.clone(),
            id: id.to_string(),
            team: "team-2".to_string(),
            agent: "codex".to_string(),
            pane: format!("%{id}"),
            state: serde_json::from_str(&format!("\"{state}\"")).expect("a state"),
            started_ms: 4,
            dispatch: dispatch.map(str::to_string),
            model: None,
            effort: None,
            written_superseded: None,
            session: None,
            ready_by_ms: None,
            hook_unreachable_since_ms: None,
            pane_missing_since_ms: None,
            taken_over: false,
            checkout: checkout.map(str::to_string),
            in_worktree: false,
            quiet_at: None,
            archive: None,
            started_by: None,
            adopted_by: None,
            on_quota_wall: None,
            quota_wait: false,
            exit_unconfirmed: None,
        };
    rows.workers.push(worker(
        "w-asleep",
        "active",
        Some("dp-asleep"),
        Some("/wt/asleep"),
    ));
    rows.workers.push(worker("w-done", "released", None, None));
    rows.workers.push(worker("w-far", "active", None, None));
    rows.attachments.push(AttachmentRow {
        run: quiet.clone(),
        dispatch: "dp-far".to_string(),
        home: "home-fp-abcd".to_string(),
        worker: "w-far".to_string(),
        state: serde_json::from_str("\"ready\"").expect("a state"),
        to_home: Vec::new(),
        acked_seq: 0,
        imported_seq: 0,
        created_ms: 4,
    });
    rows.gates.push(GateRow {
        run: quiet.clone(),
        id: "gate-1".to_string(),
        task: "t-gated".to_string(),
        question: Text::from("which way?"),
        options: vec![Text::from("left"), Text::from("right")],
        status: serde_json::from_str("\"pending\"").expect("a status"),
        resolution: Text::default(),
        created_ms: 5,
        resolved_ms: None,
        held_for: None,
    });
    rows.messages.push(MessageRow {
        run: quiet.clone(),
        id: "m-walking".to_string(),
        from: "ledger".to_string(),
        to: format!("run:{quiet}"),
        kind: serde_json::from_str("\"handover\"").expect("a kind"),
        body: Text::from(r#"{"status":"walking","steps":[{"name":"wip-commit","ok":true}]}"#),
        subject: Text::default(),
        priority: Default::default(),
        payload: Text::default(),
        thread: None,
        task: None,
        dispatch: None,
        author_seat: None,
        from_run: None,
        room: None,
        created_ms: 5,
    });
    rows.bound.push(BoundRow {
        caller: Text::from("team-2/%1"),
        run: quiet,
    });
    rows.served.push(ServedRow {
        caller: Some(Text::from("somebody")),
        request: Text::from("r-kept"),
        answer: ServedAnswer::Inline("what it printed\n".to_string()),
        fingerprint: Some(Text::from("f".repeat(64))),
        verb: None,
        filed_ms: Some(5),
        expired: false,
    });
    let mut compacted = rows.runs[1].clone();
    compacted.id = "run-compacted".to_string();
    compacted.name = Text::from("long done");
    compacted.coordinator = None;
    compacted.summary = Some(RunSummary {
        tasks: 3,
        completed: 2,
        failed: 1,
        dispatches: 4,
        workers: 2,
        messages: 9,
        gates: 1,
        headlines: vec![Text::from("drain the gate")],
        last_activity_ms: 2,
        compacted_ms: 3,
        sweeps: 1,
    });
    rows.runs.push(compacted);
    Ledger::rebuild(rows).expect("a ledger with every table")
}

/// One more status letter from the writer to the first run of
/// [`a_ledger_with_mail`].
#[cfg(test)]
pub(crate) fn one_more_letter(ledger: &mut zerocode_core::orchestration::Ledger, now_ms: i64) {
    a_letter_to(ledger, 0, now_ms);
}

/// A status letter from the writer to the run at `run_at`.
#[cfg(test)]
pub(crate) fn a_letter_to(
    ledger: &mut zerocode_core::orchestration::Ledger,
    run_at: usize,
    now_ms: i64,
) {
    use zerocode_core::orchestration::{Draft, MessageKind};
    let run = ledger.runs()[run_at].id.clone();
    ledger
        .post(
            &run,
            Draft {
                from: "worker:w-writer".to_string(),
                to: format!("run:{run}"),
                kind: MessageKind::Status,
                body: Text::from("one more"),
                subject: Text::default(),
                priority: Default::default(),
                payload: Text::default(),
                thread: None,
                task: None,
                dispatch: None,
            },
            now_ms,
        )
        .expect("a letter");
}

/// Count every statement that touches a row of the letters' table, by kind,
/// from here on (t-82988).
#[cfg(test)]
pub(crate) fn count_letter_rows(connection: &Connection) {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS letter_rows_touched (op TEXT NOT NULL);
             CREATE TRIGGER IF NOT EXISTS letter_inserted AFTER INSERT ON ledger_messages
                BEGIN INSERT INTO letter_rows_touched VALUES ('insert'); END;
             CREATE TRIGGER IF NOT EXISTS letter_updated AFTER UPDATE ON ledger_messages
                BEGIN INSERT INTO letter_rows_touched VALUES ('update'); END;
             CREATE TRIGGER IF NOT EXISTS letter_deleted AFTER DELETE ON ledger_messages
                BEGIN INSERT INTO letter_rows_touched VALUES ('delete'); END;
             DELETE FROM letter_rows_touched;",
        )
        .expect("count the letters' rows");
}

/// The letters' rows inserted, updated and deleted since
/// [`count_letter_rows`].
#[cfg(test)]
pub(crate) fn letter_rows_touched(connection: &Connection) -> (i64, i64, i64) {
    connection
        .query_row(
            "SELECT COUNT(CASE WHEN op = 'insert' THEN 1 END),
                    COUNT(CASE WHEN op = 'update' THEN 1 END),
                    COUNT(CASE WHEN op = 'delete' THEN 1 END)
               FROM letter_rows_touched",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("the letters' rows touched")
}

/// Number every run's rows by their place in the table, children's
/// parents with them, as generation one laid out all eight tables a run
/// owns rows in (t-85378, review t-85335 P3-4).
#[cfg(test)]
fn lay_out_densely(connection: &Connection, ledger_id: &str) {
    let transaction = connection
        .unchecked_transaction()
        .expect("one transaction for the renumbering");
    transaction
        .execute_batch("PRAGMA defer_foreign_keys = ON;")
        .expect("a child and its parent move together");
    for family in Family::ALL.into_iter().filter(|family| family.by_run()) {
        let table = family.table().name();
        let mut places = Vec::new();
        each(
            &transaction,
            &format!("SELECT ordinal FROM {table} WHERE ledger_id = ?1 ORDER BY ordinal"),
            ledger_id,
            |row| {
                places.push(row.get::<_, i64>(0)?);
                Ok(())
            },
        )
        .expect("the table's places");
        // Upwards: a row only ever moves down, into a place already left.
        for (dense, place) in places.into_iter().enumerate() {
            let dense = ordinal(dense).expect("an ordinal");
            transaction
                .execute(
                    &format!(
                        "UPDATE {table} SET ordinal = ?1 WHERE ledger_id = ?2 AND ordinal = ?3"
                    ),
                    params![dense, ledger_id, place],
                )
                .expect("a dense row");
            for (child, parent) in family.children() {
                transaction
                    .execute(
                        &format!(
                            "UPDATE {} SET {parent} = ?1 WHERE ledger_id = ?2 AND {parent} = ?3",
                            child.name()
                        ),
                        params![dense, ledger_id, place],
                    )
                    .expect("a dense child");
            }
        }
    }
    transaction.commit().expect("the renumbering");
}

/// Leave a populated store as a writer of generation one left it: every
/// table a run owns rows in numbered densely, one digest per table, each
/// the table's JSON, and the root over all eighteen (t-82988).
#[cfg(test)]
pub(crate) fn as_generation_one_wrote_it(
    connection: &Connection,
    ledger_id: &str,
    projection: &LedgerProjectionV1,
) {
    lay_out_densely(connection, ledger_id);
    let first = table_digests_v1(projection).expect("generation one's digests");
    connection
        .execute(
            "DELETE FROM ledger_table_digests WHERE ledger_id = ?1",
            [ledger_id],
        )
        .expect("clear the current witnesses");
    for table in LedgerTable::ALL {
        connection
            .execute(
                "INSERT INTO ledger_table_digests (
                    ledger_id, table_name, format_generation, digest
                 ) VALUES (?1, ?2, ?3, ?4)",
                params![
                    ledger_id,
                    table.name(),
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION_V1),
                    first[table.index()].as_slice()
                ],
            )
            .expect("a generation-one witness");
    }
    connection
        .execute(
            "UPDATE orchestration_ledger_heads
                SET table_digest_format_generation = ?1, table_digest_root = ?2
              WHERE ledger_id = ?3",
            params![
                i64::from(TABLE_DIGEST_FORMAT_GENERATION_V1),
                digest_rows(&first).as_slice(),
                ledger_id
            ],
        )
        .expect("a generation-one root");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store with the v5 tables and nothing in them.
    fn a_store() -> Connection {
        let connection = Connection::open_in_memory().expect("a database");
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .expect("foreign keys");
        connection
            .execute_batch(LEDGER_TABLES_SQL)
            .expect("the v5 tables");
        connection
    }

    /// A current on-disk store with no ledger in it yet.
    fn a_current_store() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        crate::workflow_store::WorkflowStore,
    ) {
        let root = tempfile::tempdir().expect("store root");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
                .expect("private root");
        }
        let path = root.path().join("workflow.sqlite");
        let store = crate::workflow_store::WorkflowStore::open(&path).expect("current store");
        (root, path, store)
    }

    /// A current on-disk store carrying every child-table shape in the
    /// load-bearing fixture.
    fn a_populated_current_store() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        crate::workflow_store::WorkflowStore,
    ) {
        let (root, path, store) = a_current_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(
            &store.connection().expect("ledger connection"),
            "main-ledger",
            0,
            1,
            &projection,
            10,
        )
        .expect("populated ledger");
        (root, path, store)
    }

    /// A ledger whose every list is longer than one and in an order that is
    /// NOT the order a database would hand back on its own.
    ///
    /// Reverse-alphabetical ids throughout, because a store that lost the
    /// order would most likely lose it INTO sorted order — the one wrong
    /// answer that looks tidy.
    fn a_ledger_where_order_is_load_bearing() -> LedgerProjectionV1 {
        LedgerProjectionV1 {
            schema: zerocode_core::orchestration::PROJECTION_SCHEMA,
            next_id: 40,
            retention_days: 7,
            swept_at_ms: 6,
            verb_tallies: vec![VerbTally {
                verb: "worker-read".to_string(),
                day_start_ms: 1_758_672_000_000,
                calls: 3,
                refused: 1,
            }],
            runs: vec![
                RunRow {
                    id: "run-2".to_string(),
                    name: Text::from("second".to_string()),
                    created_ms: 2,
                    auto: Some(Auto {
                        max: 3,
                        agent: "codex".to_string(),
                        team: "blue".to_string(),
                        pane: "%9".to_string(),
                        armed_ms: 5,
                    }),
                    summary: None,
                    /* `None` here for `started_by`'s reason (below): the
                     * canonical fixture pins that a seat column arriving
                     * additively moves no digest byte. The populated seat is
                     * exercised on its own in
                     * `a_coordinator_seat_and_an_adoption_survive_the_round_trip`. */
                    coordinator: None,
                    handover: None,
                    project: None,
                    folded: None,
                    room: None,
                },
                RunRow {
                    id: "run-1".to_string(),
                    name: Text::from("first".to_string()),
                    created_ms: 1,
                    auto: None,
                    /* A run whose rows a sweep took. It rides the fixture
                     * rather than a test of its own so that the ORDER rules
                     * this file exists for cover it too: a summary is a column
                     * like any other, and a column that only one test touches
                     * is a column the round trip does not really check. */
                    summary: Some(RunSummary {
                        tasks: 3,
                        completed: 2,
                        failed: 1,
                        dispatches: 4,
                        workers: 2,
                        messages: 9,
                        gates: 1,
                        headlines: vec![
                            Text::from("drain the gate".to_string()),
                            Text::from("pack the crate".to_string()),
                        ],
                        last_activity_ms: 11,
                        compacted_ms: 12,
                        sweeps: 2,
                    }),
                    coordinator: None,
                    handover: None,
                    project: None,
                    folded: None,
                    room: None,
                },
            ],
            tasks: vec![TaskRow {
                run: "run-2".to_string(),
                id: "t-9".to_string(),
                spec: Text::from("ship".to_string()),
                title: Text::from("the ship".to_string()),
                deps: vec!["t-3".to_string(), "t-1".to_string(), "t-2".to_string()],
                parent: None,
                status: serde_json::from_str("\"ready\"").expect("a status"),
                result: Text::from(String::new()),
                failures: 2,
                created_ms: 7,
                result_author: None,
                closed: None,
            }],
            dispatches: vec![DispatchRow {
                run: "run-2".to_string(),
                id: "dp-9".to_string(),
                task: "t-9".to_string(),
                worker: "w-9".to_string(),
                started_ms: 8,
                ended_ms: Some(9),
                succeeded: Some(false),
                // The grown link, loaded: a round trip that only carried the
                // default would pin nothing about the retry lineage.
                retry_of: Some("dp-3".to_string()),
                source: None,
                session_history: None,
                // And the federated seat whole — queue bytes included, so a
                // store that dropped the outbox would fail the byte check.
                remote: Some(zerocode_core::orchestration::RemoteSeat {
                    server: "rack-1".to_string(),
                    absorbed_seq: 2,
                    outbox: vec![zerocode_core::orchestration::RelayItem {
                        seq: 3,
                        kind: serde_json::from_str("\"status\"").expect("a kind"),
                        body: Text::from("keep-going".to_string()),
                        payload: Text::from(String::new()),
                        message: "m-out-3".to_string(),
                    }],
                    exported_seq: 2,
                }),
            }],
            workers: vec![WorkerRow {
                run: "run-2".to_string(),
                id: "w-9".to_string(),
                team: "blue".to_string(),
                agent: "codex".to_string(),
                pane: "%9".to_string(),
                state: serde_json::from_str("\"active\"").expect("a state"),
                started_ms: 8,
                dispatch: Some("dp-9".to_string()),
                // And the grown launch receipt, loaded for the same reason.
                model: Some("m-big".to_string()),
                effort: Some("high".to_string()),
                // Left empty for the digest pin's reason (below); the set
                // value rides its own round trip.
                written_superseded: None,
                session: Some(zerocode_core::ProviderSession {
                    key: zerocode_core::provider_session::SessionKey::SessionId,
                    id: "session-grown".to_string(),
                    transcript_path: Some("/tmp/session-grown.jsonl".to_string()),
                }),
                ready_by_ms: Some(61_000),
                hook_unreachable_since_ms: None,
                pane_missing_since_ms: None,
                taken_over: true,
                checkout: Some("/wt/grown".to_string()),
                // Left false for the digest pin's reason below; the set flag
                // rides the round trip on its own.
                in_worktree: false,
                quiet_at: None,
                archive: None,
                // Left empty ON PURPOSE. This fixture is what the table-digest
                // pin fingerprints, and an optional field that is skipped when
                // absent must not move those bytes — that is the whole promise
                // of growing a column additively. Naming a summoner here would
                // have forced a format-generation bump for a change that does
                // not need one, and hidden the very fact worth proving. The
                // populated path is exercised on its own below.
                started_by: None,
                adopted_by: None,
                on_quota_wall: None,
                quota_wait: false,
                exit_unconfirmed: None,
            }],
            attachments: vec![AttachmentRow {
                run: "run-2".to_string(),
                dispatch: "dp-far-1".to_string(),
                home: "home-fp-abcd".to_string(),
                worker: "w-9".to_string(),
                state: serde_json::from_str("\"ready\"").expect("a state"),
                to_home: vec![zerocode_core::orchestration::RelayItem {
                    seq: 5,
                    kind: serde_json::from_str("\"status\"").expect("a kind"),
                    body: Text::from("halfway".to_string()),
                    payload: Text::from(String::new()),
                    message: "m-2".to_string(),
                }],
                acked_seq: 4,
                imported_seq: 7,
                created_ms: 6,
            }],
            messages: vec![
                MessageRow {
                    run: "run-2".to_string(),
                    id: "m-2".to_string(),
                    from: "%9".to_string(),
                    to: "%1".to_string(),
                    kind: serde_json::from_str("\"status\"").expect("a kind"),
                    body: Text::from("second".to_string()),
                    // The grown fields, loaded: a round trip that only ever
                    // carried the defaults would pin nothing about them.
                    subject: Text::from("re: everything".to_string()),
                    priority: serde_json::from_str("\"urgent\"").expect("a priority"),
                    payload: Text::from("{\"freight\":true}".to_string()),
                    thread: None,
                    task: None,
                    dispatch: None,
                    author_seat: None,
                    from_run: None,
                    room: None,
                    created_ms: 9,
                },
                MessageRow {
                    run: "run-2".to_string(),
                    id: "m-1".to_string(),
                    from: "%9".to_string(),
                    to: "%1".to_string(),
                    kind: serde_json::from_str("\"status\"").expect("a kind"),
                    body: Text::from("first".to_string()),
                    subject: Text::default(),
                    priority: serde_json::from_str("\"normal\"").expect("a priority"),
                    payload: Text::default(),
                    thread: None,
                    task: None,
                    dispatch: None,
                    author_seat: None,
                    from_run: None,
                    room: None,
                    created_ms: 8,
                },
            ],
            inboxes: vec![InboxRow {
                run: "run-2".to_string(),
                address: "%1".to_string(),
                pending: vec!["m-2".to_string(), "m-1".to_string()],
                open: Some(Delivery {
                    id: "d-1".to_string(),
                    messages: vec!["m-2".to_string(), "m-1".to_string()],
                    /* A lease from before a holder was recorded, and it stays
                     * that way HERE on purpose: this fixture pins the digest
                     * bytes, both fields skip when absent, and a lease that
                     * carried them would move the fingerprint that says the
                     * format did not change. They are written and read back in
                     * `a_leases_holder_and_hour_survive_the_sqlite_round_trip`
                     * instead, the same split `started_by` already uses. */
                    holder: None,
                    opened_ms: None,
                }),
            }],
            bound: vec![BoundRow {
                caller: Text::from("%1".to_string()),
                run: "run-2".to_string(),
            }],
            served: vec![
                ServedRow {
                    caller: Some(Text::from("somebody".to_string())),
                    request: Text::from("r-2".to_string()),
                    answer: ServedAnswer::Check(CheckV1 {
                        run: "run-2".to_string(),
                        address: "%1".to_string(),
                        delivery: Some("d-1".to_string()),
                        messages: vec!["m-2".to_string(), "m-1".to_string()],
                    }),
                    fingerprint: Some(Text::from("f".repeat(64))),
                    verb: None,
                    filed_ms: Some(7),
                    expired: false,
                },
                ServedRow {
                    caller: None,
                    request: Text::from("r-1".to_string()),
                    answer: ServedAnswer::Inline("what it printed\n".to_string()),
                    fingerprint: None,
                    verb: None,
                    filed_ms: None,
                    expired: false,
                },
                // A tombstone: the key survives the round trip, the answer is
                // already gone, and a store that lost the flag would hand back
                // a receipt that replays as an empty answer instead of one
                // that refuses.
                ServedRow {
                    caller: Some(Text::from("somebody".to_string())),
                    request: Text::from("r-0".to_string()),
                    answer: ServedAnswer::Inline(String::new()),
                    fingerprint: Some(Text::from("e".repeat(64))),
                    verb: None,
                    filed_ms: Some(3),
                    expired: true,
                },
            ],
            acked: vec![
                AckedRow {
                    run: "run-2".to_string(),
                    address: "%1".to_string(),
                    delivery: "d-0".to_string(),
                    messages: Some(vec!["m-2".to_string(), "m-1".to_string()]),
                    seq: 1,
                    current: true,
                },
                AckedRow {
                    run: "run-2".to_string(),
                    address: "%1".to_string(),
                    delivery: "d-old".to_string(),
                    messages: None,
                    seq: 0,
                    current: false,
                },
            ],
            gates: vec![
                // Options out of alphabetical order, so a store that sorted
                // them would be caught keeping a different list.
                GateRow {
                    run: "run-2".to_string(),
                    id: "gate-2".to_string(),
                    task: "t-9".to_string(),
                    question: Text::from("which way?".to_string()),
                    options: vec![
                        Text::from("rpc".to_string()),
                        Text::from("rest".to_string()),
                    ],
                    status: serde_json::from_str("\"pending\"").expect("a status"),
                    resolution: Text::from(String::new()),
                    created_ms: 11,
                    resolved_ms: None,
                    held_for: None,
                },
                GateRow {
                    run: "run-2".to_string(),
                    id: "gate-1".to_string(),
                    task: "t-9".to_string(),
                    question: Text::from("sure?".to_string()),
                    options: Vec::new(),
                    status: serde_json::from_str("\"resolved\"").expect("a status"),
                    resolution: Text::from("sure".to_string()),
                    created_ms: 10,
                    resolved_ms: Some(12),
                    held_for: None,
                },
            ],
        }
    }

    /// What went in is what comes back — every list, in its own order.
    #[test]
    fn a_ledger_written_to_the_tables_comes_back_the_ledger_it_was() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.revision, 1);
        assert_eq!(held.projection, projection);
    }

    /// Who wrote a task's result survives the trip through SQLite, and an
    /// old row still reads back as one nobody is known to have written —
    /// which `Run::review_of` reads as a claim, never a fact (t-6815).
    ///
    /// Kept apart from the canonical fixture for the reason the summoner's
    /// test below is: the pin must stay byte-identical across this column's
    /// arrival.
    #[test]
    fn a_result_author_written_to_the_table_comes_back_and_an_older_row_stays_unknown() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.dispatches[0].source = Some("abc1234".to_string());
        let mut reviewed = projection.tasks[0].clone();
        reviewed.id = "t-10".to_string();
        reviewed.result_author = Some(ResultAuthor::Coordinator {
            seat: "team-2/%1".to_string(),
            generation: Some(3),
            attempt: Some("dp-9".to_string()),
            source: Some("abc1234".to_string()),
            completed_ms: Some(8),
            verified_ms: Some(7),
        });
        let mut reported = projection.tasks[0].clone();
        reported.id = "t-11".to_string();
        reported.result_author = Some(ResultAuthor::Worker {
            worker: "w-9".to_string(),
            dispatch: Some("dp-9".to_string()),
        });
        projection.tasks.push(reviewed.clone());
        projection.tasks.push(reported.clone());
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(
            held.projection.dispatches[0].source.as_deref(),
            Some("abc1234")
        );
        let authors: Vec<Option<&ResultAuthor>> = held
            .projection
            .tasks
            .iter()
            .map(|task| task.result_author.as_ref())
            .collect();
        assert_eq!(
            authors,
            vec![
                None,
                reviewed.result_author.as_ref(),
                reported.result_author.as_ref()
            ],
            "the row written before authorship was recorded stays unknown, and \
             the coordinator's and the worker's rows come back as written"
        );

        // A word this window does not know is refused, not guessed at — the
        // same door the status column has.
        store
            .execute(
                "UPDATE ledger_tasks SET result_author = '{\"kind\":\"nobody\"}' WHERE id = 't-10'",
                [],
            )
            .expect("the tamper");
        let refused = read(&store, "one", projection.schema).expect_err("must refuse");
        assert!(
            matches!(refused, EffectJournalError::Corrupt),
            "{refused:?}"
        );
    }

    /// Lineage survives the trip through SQLite, and an old row still reads
    /// back as one nobody recorded a summoner for.
    ///
    /// Kept apart from the canonical fixture on purpose: that one pins the
    /// digest and must stay byte-identical across this column's arrival, so
    /// the column needs somewhere else to actually be written and read.
    #[test]
    fn a_summoner_written_to_the_table_comes_back_and_an_older_row_stays_empty() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        let mut child = projection.workers[0].clone();
        child.id = "w-10".to_string();
        child.started_by = Some(projection.workers[0].id.clone());
        projection.workers.push(child);
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        let summoners: Vec<Option<&str>> = held
            .projection
            .workers
            .iter()
            .map(|worker| worker.started_by.as_deref())
            .collect();
        assert_eq!(
            summoners,
            vec![None, Some("w-9")],
            "the row written before summoners were recorded stays empty, and \
             the one that names its parent keeps it"
        );
    }

    /// The release a person's row named when its live successor ran
    /// (t-125871) survives the trip through SQLite, and a row written before
    /// the column existed reads back as one with none — kept apart from the
    /// canonical fixture for the digest pin's reason.
    #[test]
    fn a_superseded_written_release_comes_back_and_an_older_row_stays_empty() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        let mut followed = projection.workers[0].clone();
        followed.id = "w-11".to_string();
        followed.written_superseded = Some("example-family-a-max".to_string());
        projection.workers.push(followed);
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        let written: Vec<Option<&str>> = held
            .projection
            .workers
            .iter()
            .map(|worker| worker.written_superseded.as_deref())
            .collect();
        assert_eq!(written, vec![None, Some("example-family-a-max")]);
    }

    #[test]
    fn a_superseded_written_release_keeps_the_legacy_integrity_values() {
        let mut projection = a_ledger_where_order_is_load_bearing();
        let legacy = (
            bytes_held(&projection),
            table_digests_v1(&projection).unwrap(),
            generation_two_root(&projection),
        );
        projection.workers[0].written_superseded = Some("example-family-a-max".into());
        assert_eq!(
            (
                bytes_held(&projection),
                table_digests_v1(&projection).unwrap(),
                generation_two_root(&projection),
            ),
            legacy,
        );

        let (_root, path, store) = a_current_store();
        let connection = store.connection().unwrap();
        write(&connection, "one", 0, 1, &projection, 10).unwrap();
        // The previous reader selects the same columns as a store with no
        // value in this column. Leave the persisted integrity values alone.
        connection
            .execute("UPDATE ledger_workers SET written_superseded = NULL", [])
            .unwrap();
        drop(connection);
        drop(store);
        crate::workflow_store::WorkflowStore::open(&path).expect("legacy view opens");
    }

    /// Who holds an open batch, and since when, survives the trip through
    /// SQLite — and a lease written before either was recorded still reads
    /// back as one nobody wrote a holder down for.
    ///
    /// That `None` is load-bearing rather than cosmetic: `Ledger::deliver`
    /// reads it as "nobody wrote it down" and lets the next caller ADOPT the
    /// batch, where a guessed holder would make that caller a stranger and
    /// hand its own lease away on the next look.
    ///
    /// Kept apart from the canonical fixture for the reason `started_by` is:
    /// that one pins the digest bytes and must stay byte-identical across
    /// these columns' arrival, so they need somewhere else to be written and
    /// read.
    #[test]
    fn a_leases_holder_and_hour_survive_the_sqlite_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        let mut owned = projection.inboxes[0].clone();
        owned.address = "run:run-2".to_string();
        owned.pending = Vec::new();
        let open = owned.open.as_mut().expect("the fixture leases a batch");
        open.id = "d-2".to_string();
        open.messages = vec!["m-1".to_string()];
        open.holder = Some("team-1/%1".to_string());
        open.opened_ms = Some(1_787_913_312_410);
        projection.inboxes.push(owned);
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        let leases: Vec<(Option<&str>, Option<i64>)> = held
            .projection
            .inboxes
            .iter()
            .filter_map(|row| row.open.as_ref())
            .map(|open| (open.holder.as_deref(), open.opened_ms))
            .collect();
        assert_eq!(
            leases,
            vec![
                (None, None),
                (Some("team-1/%1"), Some(1_787_913_312_410_i64)),
            ],
            "a lease from before holders were recorded must stay empty, and \
             the one that names its seat must keep both halves"
        );
    }

    /// t-98182 L6: the run a pane-signed letter was written from is what an
    /// answer's copy follows back after a restart, so it survives the store;
    /// a row written before it reads back with none.
    #[test]
    fn the_run_a_letter_was_written_from_survives_the_sqlite_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.messages[0].from_run = Some("run-7".to_string());
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        let written_from: Vec<Option<&str>> = held
            .projection
            .messages
            .iter()
            .map(|row| row.from_run.as_deref())
            .collect();
        assert_eq!(written_from, vec![Some("run-7"), None]);
    }

    #[test]
    fn hook_delivery_failure_time_survives_the_sqlite_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.workers[0].hook_unreachable_since_ms = Some(60_500);
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(
            held.projection.workers[0].hook_unreachable_since_ms,
            Some(60_500)
        );
    }

    #[test]
    fn pane_missing_time_survives_the_sqlite_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.workers[0].pane_missing_since_ms = Some(70_500);
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(
            held.projection.workers[0].pane_missing_since_ms,
            Some(70_500)
        );
    }

    /// The worker a hold is for crosses the disk with the gate, and a gate a
    /// person opened keeps its `None`.
    #[test]
    fn a_hold_survives_the_sqlite_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.gates[0].held_for = Some("w-9".to_string());
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection.gates[0].held_for.as_deref(), Some("w-9"));
        assert_eq!(held.projection.gates[1].held_for, None);
    }

    /// The root generation two digests a projection to, as a write and an
    /// open both make it.
    fn generation_two_root(projection: &LedgerProjectionV1) -> TableDigest {
        let mut work = WriteWork::ZERO;
        let digests = Family::ALL
            .into_iter()
            .map(|family| {
                lay_out(family, projection, None, None, None, &mut work)
                    .expect("a family laid out")
                    .digest
            })
            .collect::<Vec<_>>();
        digest_rows(&digests)
    }

    /// This fingerprint is the persisted table-digest format contract. A
    /// deliberate serializer or manual-row encoding change must bump the
    /// generation and refresh both halves of this expectation together.
    ///
    /// Generation one's half is unchanged by t-2512 on purpose: the
    /// coordinator seat and the adoption generation arrived as
    /// `skip_serializing_if` columns, so a store written before them digests
    /// byte-for-byte as it did. It is pinned still (t-82988), because an
    /// open checks a store's generation-one witnesses with it before it
    /// replaces them.
    #[test]
    fn canonical_populated_fixture_pins_table_digest_format_generation() {
        let projection = a_ledger_where_order_is_load_bearing();
        let first = table_digests_v1(&projection).expect("generation one's table digests");

        assert_eq!(
            (TABLE_DIGEST_FORMAT_GENERATION_V1, digest_rows(&first)),
            (
                1,
                [
                    254, 174, 178, 207, 0, 10, 223, 93, 246, 117, 52, 102, 200, 237, 234, 184, 161,
                    174, 107, 20, 180, 226, 124, 125, 128, 205, 200, 27, 118, 189, 38, 23,
                ],
            ),
            "generation one's digest bytes changed, and stores it wrote would read as corrupt"
        );
        assert_eq!(
            (
                TABLE_DIGEST_FORMAT_GENERATION,
                generation_two_root(&projection)
            ),
            (
                2,
                [
                    30, 50, 21, 159, 207, 255, 96, 49, 178, 56, 78, 195, 176, 185, 219, 194, 125,
                    222, 89, 253, 176, 11, 60, 253, 42, 226, 142, 219, 120, 215, 30, 9,
                ],
            ),
            "table-digest bytes changed without an explicit format decision"
        );
    }

    /// A held seat and an adoption generation cross the disk whole, and a
    /// store aged to before either column existed reads the same rows back
    /// with neither (the migration half rides `current_schema_column_growth_
    /// keeps_a_populated_ledger_readable`, which drops the seat column too).
    #[test]
    fn a_coordinator_seat_and_an_adoption_survive_the_round_trip() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.runs[0].coordinator = Some(CoordinatorSeat {
            seat: "blue/%1".to_string(),
            actor: Some("actor-of-the-blue-leader".to_string()),
            generation: 2,
            since_ms: 4,
            vacated_ms: None,
            handover: None,
        });
        projection.runs[1].coordinator = Some(CoordinatorSeat {
            seat: "red/%1".to_string(),
            actor: None,
            generation: 5,
            since_ms: 6,
            vacated_ms: Some(7),
            handover: None,
        });
        projection.workers[0].adopted_by = Some(2);
        // The handover standing order and a summons' own alternative ride
        // the same trip (t-3059): one JSON document each, like the seat.
        projection.runs[1].handover = Some(HandoverPolicy {
            on_quota_wall: Some(Pinned {
                agent: "claude".to_string(),
                model: Some("fable-5-1".to_string()),
                effort: Some("high".to_string()),
            }),
            wip_commit: true,
            on_transient_error: None,
            quota_wait: true,
            on_classifier_decline: Some(Pinned {
                agent: "claude".to_string(),
                model: Some("claude-opus-4-8".to_string()),
                effort: None,
            }),
            armed_ms: 8,
        });
        projection.workers[0].on_quota_wall = Some(Pinned {
            agent: "codex".to_string(),
            model: None,
            effort: None,
        });
        // And its own `wait` beside it (t-6427).
        projection.workers[0].quota_wait = true;
        // And whether its checkout is its own tree (t-78914).
        projection.workers[0].in_worktree = true;
        // And a switch's close nobody saw end (t-7538), the same way.
        projection.workers[0].exit_unconfirmed = Some(zerocode_core::orchestration::ExitWitness {
            group: 4_242,
            started: Some("Thu Sep 25 04:10:00 2026".to_string()),
        });
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, projection);
    }

    /// The handover policy's and the alternative's names count toward the
    /// head's byte total, for the seat's reason: a string the accounting
    /// skips is one a direct SQLite change could grow unwatched.
    #[test]
    fn handover_bytes_are_part_of_the_head_integrity_count() {
        let mut projection = a_ledger_where_order_is_load_bearing();
        let without = bytes_held(&projection);
        projection.runs[0].handover = Some(HandoverPolicy {
            on_quota_wall: Some(Pinned {
                agent: "claude".to_string(),
                model: Some("fable-5-1".to_string()),
                effort: None,
            }),
            wip_commit: false,
            on_transient_error: None,
            quota_wait: false,
            on_classifier_decline: Some(Pinned {
                agent: "zo".to_string(),
                model: None,
                effort: None,
            }),
            armed_ms: 1,
        });
        projection.workers[0].on_quota_wall = Some(Pinned {
            agent: "codex".to_string(),
            model: Some("gpt-5".to_string()),
            effort: Some("high".to_string()),
        });
        assert_eq!(
            bytes_held(&projection) - without,
            ("claude".len()
                + "fable-5-1".len()
                + "zo".len()
                + "codex".len()
                + "gpt-5".len()
                + "high".len()) as u64,
            "handover text is invisible to bytes_held"
        );
    }

    #[test]
    fn unversioned_digest_rows_and_head_are_adopted_as_generation_one() {
        let (_root, path, store) = a_populated_current_store();
        let projection = a_ledger_where_order_is_load_bearing();
        let connection = store.connection().expect("age the digest metadata");
        as_generation_one_wrote_it(&connection, "main-ledger", &projection);
        connection
            .execute_batch(
                "ALTER TABLE ledger_table_digests DROP COLUMN format_generation;
                 ALTER TABLE orchestration_ledger_heads DROP COLUMN table_digest_root;
                 ALTER TABLE orchestration_ledger_heads
                    DROP COLUMN table_digest_format_generation;",
            )
            .expect("the unversioned digest shape");
        drop(connection);
        drop(store);

        /* Adopted as generation one, checked against generation one's own
         * digests of the rows, then replaced (t-82988): no witness of an
         * older generation stays, and the root is the current one. */
        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("generation-one metadata remains evidence");
        let adopted: i64 = reopened
            .connection()
            .expect("inspect adopted metadata")
            .query_row(
                "SELECT COUNT(*) FROM ledger_table_digests WHERE ledger_id = 'main-ledger'",
                [],
                |row| row.get(0),
            )
            .expect("adopted digest rows");
        let adopted_root: (i64, Vec<u8>) = reopened
            .connection()
            .expect("inspect adopted root")
            .query_row(
                "SELECT table_digest_format_generation, table_digest_root
                   FROM orchestration_ledger_heads WHERE ledger_id = 'main-ledger'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("adopted aggregate root");

        assert_eq!(
            (adopted, adopted_root),
            (
                0,
                (
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                    generation_two_root(&projection).to_vec(),
                ),
            )
        );
    }

    #[test]
    fn unversioned_digest_evidence_still_refuses_a_dropped_child() {
        let (_root, path, store) = a_populated_current_store();
        let connection = store.connection().expect("damage the unversioned store");
        as_generation_one_wrote_it(
            &connection,
            "main-ledger",
            &a_ledger_where_order_is_load_bearing(),
        );
        connection
            .execute_batch(
                "ALTER TABLE ledger_table_digests DROP COLUMN format_generation;
                 ALTER TABLE orchestration_ledger_heads DROP COLUMN table_digest_root;
                 ALTER TABLE orchestration_ledger_heads
                    DROP COLUMN table_digest_format_generation;
                 DROP TABLE ledger_task_deps;",
            )
            .expect("remove a populated child after the old writer's digest");
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path);
        assert!(matches!(
            reopened,
            Err(crate::workflow_store::WorkflowStoreError::Corrupt)
        ));
    }

    #[test]
    fn same_generation_digest_refuses_semantic_row_tamper_on_reopen() {
        let (_root, path, store) = a_populated_current_store();
        store
            .connection()
            .expect("tamper connection")
            .execute(
                "UPDATE ledger_task_deps SET dep = 'tampered-without-moving-the-head'
                  WHERE ledger_id = 'main-ledger'",
                [],
            )
            .expect("same-generation semantic tamper");
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path);
        assert!(matches!(
            reopened,
            Err(crate::workflow_store::WorkflowStoreError::Corrupt)
        ));
    }

    #[test]
    fn older_format_metadata_is_invalidated_and_reseeded_per_ledger() {
        let (_root, path, store) = a_populated_current_store();
        let first = a_ledger_where_order_is_load_bearing();
        let mut second = first.clone();
        second.next_id += 1;
        let connection = store.connection().expect("two-ledger connection");
        write(&connection, "second-ledger", 0, 1, &second, 10).expect("write the second ledger");
        let second_metadata_before: (i64, Vec<u8>, Vec<u8>) = connection
            .query_row(
                "SELECT heads.table_digest_format_generation,
                        heads.table_digest_root, digests.digest
                   FROM orchestration_ledger_heads AS heads
                   JOIN ledger_table_digests AS digests
                     ON digests.ledger_id = heads.ledger_id
                  WHERE heads.ledger_id = 'second-ledger' AND digests.table_name = ?1",
                [LedgerTable::Tasks.name()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("second ledger metadata");
        // A generation this window does not know: stale, never evidence.
        let older_generation = TABLE_DIGEST_FORMAT_GENERATION_V1
            .checked_sub(1)
            .expect("generation one has an older sentinel");
        connection
            .execute(
                "UPDATE ledger_table_digests SET format_generation = ?1
                  WHERE ledger_id = 'main-ledger'",
                [i64::from(older_generation)],
            )
            .expect("age one ledger's table metadata");
        connection
            .execute(
                "UPDATE orchestration_ledger_heads
                    SET table_digest_format_generation = ?1
                  WHERE ledger_id = 'main-ledger'",
                [i64::from(older_generation)],
            )
            .expect("age one ledger's aggregate metadata");
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("stale metadata is not current-format corruption");
        let connection = reopened.connection().expect("reopened connection");
        let stale_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM ledger_table_digests
                  WHERE ledger_id = 'main-ledger'",
                [],
                |row| row.get(0),
            )
            .expect("stale rows were invalidated");
        let stale_root: (Option<i64>, Option<Vec<u8>>) = connection
            .query_row(
                "SELECT table_digest_format_generation, table_digest_root
                   FROM orchestration_ledger_heads WHERE ledger_id = 'main-ledger'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("stale root was invalidated");
        let second_metadata_after: (i64, Vec<u8>, Vec<u8>) = connection
            .query_row(
                "SELECT heads.table_digest_format_generation,
                        heads.table_digest_root, digests.digest
                   FROM orchestration_ledger_heads AS heads
                   JOIN ledger_table_digests AS digests
                     ON digests.ledger_id = heads.ledger_id
                  WHERE heads.ledger_id = 'second-ledger' AND digests.table_name = ?1",
                [LedgerTable::Tasks.name()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("other ledger metadata remains");
        write(&connection, "main-ledger", 1, 2, &first, 11)
            .expect("the next write reseeds stale metadata");
        let reseeded: (i64, i64, i64, i64, Vec<u8>) = connection
            .query_row(
                "SELECT COUNT(*), MIN(digests.format_generation),
                        MAX(digests.format_generation),
                        heads.table_digest_format_generation, heads.table_digest_root
                   FROM orchestration_ledger_heads AS heads
                   JOIN ledger_table_digests AS digests
                     ON digests.ledger_id = heads.ledger_id
                  WHERE heads.ledger_id = 'main-ledger'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .expect("reseeded metadata");
        let expected_root = generation_two_root(&first).to_vec();

        assert_eq!(
            (stale_count, stale_root, second_metadata_after, reseeded,),
            (
                0,
                (None, None),
                second_metadata_before,
                (
                    i64::try_from(FAMILY_COUNT).expect("family count fits SQLite"),
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                    i64::from(TABLE_DIGEST_FORMAT_GENERATION),
                    expected_root,
                ),
            )
        );
    }

    #[test]
    fn stale_generation_does_not_hide_a_same_generation_mismatch() {
        let (_root, path, store) = a_populated_current_store();
        // A generation this window does not know: stale, never evidence.
        let older_generation = TABLE_DIGEST_FORMAT_GENERATION_V1
            .checked_sub(1)
            .expect("generation one has an older sentinel");
        store
            .connection()
            .expect("mixed-generation damage connection")
            .execute(
                "UPDATE orchestration_ledger_heads
                    SET table_digest_format_generation = ?1
                  WHERE ledger_id = 'main-ledger'",
                [i64::from(older_generation)],
            )
            .expect("age the aggregate root");
        let connection = store.connection().expect("table damage connection");
        connection
            .execute(
                "UPDATE ledger_table_digests SET format_generation = ?1
                  WHERE ledger_id = 'main-ledger' AND table_name = ?2",
                params![i64::from(older_generation), LedgerTable::Tasks.name()],
            )
            .expect("age one table witness");
        connection
            .execute(
                "UPDATE ledger_gate_options SET choice = 'ftp'
                  WHERE ledger_id = 'main-ledger' AND ordinal = 0",
                [],
            )
            .expect("tamper a differently witnessed table");
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path);
        assert!(matches!(
            reopened,
            Err(crate::workflow_store::WorkflowStoreError::Corrupt)
        ));
    }

    #[test]
    fn runtime_read_does_not_consult_table_digest_metadata() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("write the ledger");
        store
            .execute_batch("DROP TABLE ledger_table_digests;")
            .expect("remove open-time-only metadata");

        let held = read(&store, "one", projection.schema)
            .expect("runtime read does not run the open-time digest scan")
            .expect("the ledger remains");
        assert_eq!(held.projection, projection);
    }

    #[test]
    fn current_schema_reopen_refuses_missing_populated_queue_children() {
        for table in [
            LedgerTable::RunAutos,
            LedgerTable::TaskDeps,
            LedgerTable::GateOptions,
            LedgerTable::InboxPending,
            LedgerTable::InboxOpenMessages,
        ] {
            let (_root, path, store) = a_populated_current_store();
            store
                .connection()
                .expect("damage connection")
                .execute_batch(&format!("DROP TABLE {};", table.name()))
                .expect("drop populated child table");
            drop(store);

            let reopened = crate::workflow_store::WorkflowStore::open(&path);
            assert!(
                matches!(
                    reopened,
                    Err(crate::workflow_store::WorkflowStoreError::Corrupt)
                ),
                "{} reopened as {reopened:?}",
                table.name()
            );
        }
    }

    #[test]
    fn current_schema_reopen_refuses_missing_populated_receipt_children() {
        for table in [LedgerTable::ServedMessages, LedgerTable::AckedMessages] {
            let (_root, path, store) = a_populated_current_store();
            store
                .connection()
                .expect("damage connection")
                .execute_batch(&format!("DROP TABLE {};", table.name()))
                .expect("drop populated child table");
            drop(store);

            let reopened = crate::workflow_store::WorkflowStore::open(&path);
            assert!(
                matches!(
                    reopened,
                    Err(crate::workflow_store::WorkflowStoreError::Corrupt)
                ),
                "{} reopened as {reopened:?}",
                table.name()
            );
        }
    }

    #[test]
    fn current_schema_reopen_refuses_child_and_digest_table_co_loss() {
        let (_root, path, store) = a_populated_current_store();
        store
            .connection()
            .expect("damage connection")
            .execute_batch(
                "DROP TABLE ledger_task_deps;
                 DROP TABLE ledger_table_digests;",
            )
            .expect("remove both a child and its per-table witnesses");
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path);
        assert!(matches!(
            reopened,
            Err(crate::workflow_store::WorkflowStoreError::Corrupt)
        ));
    }

    #[test]
    fn current_schema_column_growth_keeps_a_populated_ledger_readable() {
        let (_root, path, store) = a_populated_current_store();
        let mut expected = a_ledger_where_order_is_load_bearing();
        expected.workers[0].session = None;
        store
            .connection()
            .expect("age the populated store")
            .execute_batch(&format!(
                "ALTER TABLE ledger_workers DROP COLUMN session;
                 ALTER TABLE ledger_dispatches DROP COLUMN session_history;
                 ALTER TABLE ledger_workers DROP COLUMN pane_missing_since_ms;
                 ALTER TABLE ledger_inboxes DROP COLUMN open_holder;
                 ALTER TABLE ledger_inboxes DROP COLUMN open_opened_ms;
                 ALTER TABLE ledger_runs DROP COLUMN coordinator;
                 ALTER TABLE ledger_workers DROP COLUMN adopted_by;
                 ALTER TABLE ledger_runs DROP COLUMN handover;
                 ALTER TABLE ledger_workers DROP COLUMN on_quota_wall;
                 ALTER TABLE ledger_workers DROP COLUMN quota_wait;
                 ALTER TABLE ledger_workers DROP COLUMN exit_unconfirmed;
                 ALTER TABLE ledger_runs DROP COLUMN project;
                 ALTER TABLE ledger_workers DROP COLUMN in_worktree;
                 ALTER TABLE ledger_workers DROP COLUMN written_superseded;
                 ALTER TABLE ledger_runs DROP COLUMN folded;
                 ALTER TABLE ledger_runs DROP COLUMN room;
                 UPDATE orchestration_ledger_heads SET bytes_held = {};",
                bytes_held(&expected)
            ))
            .expect("the populated shape before the session, pane, lease and seat columns existed");
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("the additive column migration opens");
        let held = read(
            &reopened.connection().expect("read the migrated ledger"),
            "main-ledger",
            expected.schema,
        )
        .expect("the migrated ledger reads")
        .expect("the ledger remains");
        assert_eq!(held.projection, expected);
    }

    #[test]
    fn session_history_round_trips_and_its_private_bytes_are_counted() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        let before = bytes_held(&projection);
        let session = zerocode_core::ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "history-conversation".into(),
            transcript_path: Some("/transcripts/history.jsonl".into()),
        };
        let mut history = zerocode_core::orchestration::SessionHistory::from_start();
        assert!(history.observe(&session));
        projection.dispatches[0].session_history = Some(history);
        assert_eq!(
            bytes_held(&projection) - before,
            (session.id.len() + session.transcript_path.as_ref().expect("path").len()) as u64
        );
        write(&store, "history", 0, 1, &projection, 10).expect("write history");
        let reopened = read(&store, "history", projection.schema)
            .expect("read history")
            .expect("stored history");
        assert_eq!(reopened.projection, projection);
    }

    /// The head's derived byte count covers every private session byte too.
    /// Leaving this field out makes a direct SQLite change to the new column
    /// invisible to the store's only row-size consistency check.
    #[test]
    fn worker_session_bytes_are_part_of_the_head_integrity_count() {
        let mut projection = a_ledger_where_order_is_load_bearing();
        let session = projection.workers[0]
            .session
            .take()
            .expect("the fixture carries a provider session");
        let without = bytes_held(&projection);
        let expected = session.id.len()
            + session
                .transcript_path
                .as_ref()
                .map_or(0, std::string::String::len);
        projection.workers[0].session = Some(session);

        assert_eq!(
            bytes_held(&projection) - without,
            expected as u64,
            "provider-session text is invisible to bytes_held"
        );
    }

    /// A run's project rides the round trip whole — the root, how it was
    /// learned, when and from which seat — and its root and seat count toward
    /// the head's byte total, for the seat's reason (t-65286).
    #[test]
    fn a_run_project_round_trips_and_its_text_is_part_of_the_head_integrity_count() {
        use zerocode_core::orchestration::ProjectSource;
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        let without = bytes_held(&projection);
        let stated = RunProject {
            root: "/Users/dev/a/.git".to_string(),
            source: ProjectSource::Created,
            at_ms: 4,
            seat: Some("blue/%1".to_string()),
        };
        let inferred = RunProject {
            root: "/Users/dev/b".to_string(),
            source: ProjectSource::Workers,
            at_ms: 5,
            seat: None,
        };
        let expected = stated.root.len() + "blue/%1".len() + inferred.root.len();
        projection.runs[0].project = Some(stated);
        projection.runs[1].project = Some(inferred);
        assert_eq!(
            bytes_held(&projection) - without,
            expected as u64,
            "project text is invisible to bytes_held"
        );
        write(&store, "projects", 0, 1, &projection, 10).expect("write projects");
        let reopened = read(&store, "projects", projection.schema)
            .expect("read projects")
            .expect("stored projects");
        assert_eq!(reopened.projection, projection);
    }

    /// The coordinator seat's names count toward the head's byte total, for
    /// the session's reason: a string the accounting skips is one a direct
    /// SQLite change could grow unwatched (t-2512).
    #[test]
    fn coordinator_seat_bytes_are_part_of_the_head_integrity_count() {
        let mut projection = a_ledger_where_order_is_load_bearing();
        let without = bytes_held(&projection);
        let seat = CoordinatorSeat {
            seat: "blue/%1".to_string(),
            actor: Some("actor-of-the-blue-leader".to_string()),
            generation: 2,
            since_ms: 4,
            vacated_ms: None,
            handover: None,
        };
        let expected = seat.seat.len() + seat.actor.as_ref().map_or(0, String::len);
        projection.runs[0].coordinator = Some(seat);
        assert_eq!(
            bytes_held(&projection) - without,
            expected as u64,
            "seat text is invisible to bytes_held"
        );
    }

    /// The byte-accounting assertion above crosses SQLite here. A session row
    /// changed without the head in the same transaction is not a generation
    /// this store wrote and must fail closed on read.
    #[test]
    fn a_session_change_without_its_head_count_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("write the session generation");
        let changed = zerocode_core::ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "a-different-and-longer-session-id".to_string(),
            transcript_path: Some("/a/different/and/longer/transcript.jsonl".to_string()),
        };
        store
            .execute(
                "UPDATE ledger_workers SET session = ?1 WHERE ledger_id = 'one'",
                [serde_json::to_string(&changed).expect("encode changed session")],
            )
            .expect("change only the worker row");

        assert!(
            matches!(
                read(&store, "one", projection.schema),
                Err(EffectJournalError::Corrupt)
            ),
            "a changed session was invisible to the head consistency check"
        );
    }

    /// A stale derived byte count remains corruption to every ordinary read;
    /// only the boot repair reader may carry the rows on to full validation.
    #[test]
    fn only_the_repair_reader_can_inspect_a_stale_derived_byte_count() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");
        store
            .execute(
                "UPDATE orchestration_ledger_heads
                    SET bytes_held = bytes_held + 1
                  WHERE ledger_id = 'one'",
                [],
            )
            .expect("age the derived count");

        assert!(
            matches!(
                read(&store, "one", projection.schema),
                Err(EffectJournalError::Corrupt)
            ),
            "an ordinary read accepted a stale bound"
        );
        let held = read_repairable(&store, "one", projection.schema)
            .expect("the repair reader parses rows")
            .expect("the ledger stands");
        assert!(!held.bytes_match);
        assert_eq!(held.projection, projection);
    }

    /// A ledger written twice is the second one, not both.
    #[test]
    fn writing_again_replaces_the_rows_rather_than_adding_to_them() {
        let store = a_store();
        let first = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &first, 10).expect("it writes");

        let mut second = first.clone();
        second.messages.truncate(1);
        second.inboxes[0].pending.truncate(1);
        second.acked[0].current = false;
        second.acked[1].current = true;
        write(&store, "one", 1, 2, &second, 11).expect("it writes again");

        let held = read(&store, "one", second.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, second);
        assert_eq!(held.revision, 2);
    }

    /// The table list and the families are two spellings of one fact the DDL
    /// already states in its foreign keys.
    ///
    /// Derived here from `LEDGER_TABLES_SQL` rather than repeated: a table
    /// added to the schema without a place in `ALL` would be written but never
    /// digested; a `REFERENCES` added without its child in a [`Family`] would
    /// leave a child no row rewrite clears first and no digest covers. The
    /// digest tables are metadata, so theirs are the only foreign keys the
    /// families may leave out. Every table is a family's own or one family's
    /// child, never both and never twice. One test, so these cannot drift
    /// apart.
    #[test]
    fn the_typed_table_list_is_the_ddl_read_back() {
        use std::collections::BTreeSet;
        let mut tables = BTreeSet::new();
        let mut pairs = BTreeSet::new();
        let mut child: Option<String> = None;
        for line in LEDGER_TABLES_SQL.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
                let name = rest.split(' ').next().unwrap_or("").to_string();
                if name.starts_with("ledger_") && !name.ends_with("_digests") {
                    tables.insert(name.clone());
                }
                child = Some(name);
            } else if let Some(at) = line.find("REFERENCES ") {
                let parent = line[at + "REFERENCES ".len()..]
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .to_string();
                if parent.starts_with("ledger_")
                    && let Some(child) = child.as_ref()
                    && !child.ends_with("_digests")
                {
                    pairs.insert((parent, child.clone()));
                }
            }
        }
        let listed: BTreeSet<String> = LedgerTable::ALL
            .into_iter()
            .map(|table| table.name().to_string())
            .collect();
        assert_eq!(
            listed, tables,
            "`ALL` and the DDL disagree on the projection tables"
        );
        let typed: BTreeSet<(String, String)> = Family::ALL
            .into_iter()
            .flat_map(|family| {
                family.children().iter().map(move |(child, _)| {
                    (family.table().name().to_string(), child.name().to_string())
                })
            })
            .collect();
        assert_eq!(
            typed, pairs,
            "the families' children and the DDL's foreign keys disagree"
        );
        let mut held = Family::ALL
            .into_iter()
            .flat_map(|family| {
                std::iter::once(family.table())
                    .chain(family.children().iter().map(|(child, _)| *child))
            })
            .map(|table| table.name().to_string())
            .collect::<Vec<_>>();
        held.sort();
        let mut every: Vec<String> = tables.into_iter().collect();
        every.sort();
        assert_eq!(
            held, every,
            "a table no family holds, or one two families hold"
        );
        for (child, parent) in Family::ALL.into_iter().flat_map(|family| family.children()) {
            assert!(
                LEDGER_TABLES_SQL.contains(&format!("{parent} INTEGER NOT NULL")),
                "{} names its parent by a column the DDL does not hold",
                child.name()
            );
        }
        for (at, table) in LedgerTable::ALL.into_iter().enumerate() {
            assert_eq!(
                table.index(),
                at,
                "{} indexes away from its place in `ALL`",
                table.name()
            );
            assert_eq!(LedgerTable::from_name(table.name()), Some(table));
        }
        for (at, family) in Family::ALL.into_iter().enumerate() {
            assert_eq!(family.index(), at, "{family:?} indexes away from its place");
            assert_eq!(Family::owning(family.table()), Some(family));
        }
    }

    /// A receipt-only mutation does not rewrite an unrelated parent table,
    /// nor the receipts already there.
    ///
    /// The triggers make the negative assertion executable: the old
    /// clear-and-reinsert path would delete the run before it reached the
    /// changed receipt, and a write with no memory of the receipts would
    /// rewrite them all; the write through the store's memory adds one.
    #[test]
    fn a_changed_receipt_does_not_rewrite_unchanged_tables() {
        let store = a_store();
        let written = WrittenLedgers::default();
        let first = a_ledger_where_order_is_load_bearing();
        write_remembered(&store, &written, "one", 0, 1, (&first).into(), 10).expect("it writes");
        store
            .execute_batch(
                "CREATE TRIGGER reject_unchanged_run_delete
                    BEFORE DELETE ON ledger_runs
                    BEGIN SELECT RAISE(ABORT, 'unchanged run rewrite'); END;",
            )
            .expect("the guard");
        store
            .execute_batch(
                "CREATE TRIGGER reject_unchanged_receipt_update
                    BEFORE UPDATE ON ledger_served
                    BEGIN SELECT RAISE(ABORT, 'unchanged receipt rewrite'); END;
                 CREATE TRIGGER reject_unchanged_receipt_delete
                    BEFORE DELETE ON ledger_served
                    BEGIN SELECT RAISE(ABORT, 'unchanged receipt rewrite'); END;",
            )
            .expect("the receipt guard");

        let mut second = first.clone();
        second.served.push(ServedRow {
            caller: None,
            request: Text::from("r-new"),
            answer: ServedAnswer::Inline("new answer".to_string()),
            fingerprint: None,
            verb: None,
            filed_ms: Some(13),
            expired: false,
        });
        write_remembered(&store, &written, "one", 1, 2, (&second).into(), 14)
            .expect("only the receipt changed");
        store
            .execute_batch("DROP TRIGGER reject_unchanged_run_delete;")
            .expect("remove the guard");
        store
            .execute_batch(
                "DROP TRIGGER reject_unchanged_receipt_update;
                 DROP TRIGGER reject_unchanged_receipt_delete;",
            )
            .expect("remove the receipt guard");

        let held = read(&store, "one", second.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, second);
        assert_eq!(held.revision, 2);
    }

    /// One letter's write adds its one row to the letters' table, touches no
    /// other letter, and digests only what moved (t-82988).
    ///
    /// Before it a letter's write deleted and re-inserted every letter the
    /// ledger held — 43,540 on the person's machine — and serialized the
    /// whole ledger, 44 MB, for its table digests.
    #[test]
    fn one_letter_adds_one_row_and_digests_only_what_moved() {
        const LETTERS: usize = 2_000;
        const LETTER_BYTES: usize = 500;
        let store = a_store();
        let written = WrittenLedgers::default();
        let mut ledger = a_ledger_with_mail(LETTERS);
        write_remembered(
            &store,
            &written,
            "one",
            0,
            1,
            (&ledger.export_marked()).into(),
            10,
        )
        .expect("the ledger's first write");
        count_letter_rows(&store);

        one_more_letter(&mut ledger, 11);
        let export = ledger.export_marked();
        let before = write_work_here();
        write_remembered(&store, &written, "one", 1, 2, (&export).into(), 11)
            .expect("the letter's write");
        let spent = write_work_here().since(before);

        assert_eq!(
            letter_rows_touched(&store),
            (1, 0, 0),
            "(inserted, updated, deleted) letters for one new letter"
        );
        assert!(
            spent.rows_digested < (LETTERS / 10) as u64
                && spent.bytes_digested < (LETTERS * LETTER_BYTES / 10) as u64,
            "one letter's write digested {spent:?} of a ledger of {LETTERS} letters"
        );
        let held = read(&store, "one", export.projection().schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, *export.projection());
    }

    /// Each receipt's own digest, by the receipt's ordinal.
    type ReceiptDigests = Vec<(i64, Vec<u8>)>;

    /// The store as the next open finds it: the rows read back, the root
    /// the head holds, and each receipt's own digest beside it.
    fn what_the_store_holds(
        connection: &Connection,
        ledger_id: &str,
    ) -> (LedgerProjectionV1, Vec<u8>, ReceiptDigests) {
        let held = read(
            connection,
            ledger_id,
            zerocode_core::orchestration::PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        let root: Vec<u8> = connection
            .query_row(
                "SELECT table_digest_root FROM orchestration_ledger_heads WHERE ledger_id = ?1",
                [ledger_id],
                |row| row.get(0),
            )
            .expect("the root");
        let mut receipts = Vec::new();
        each(
            connection,
            "SELECT ordinal, digest FROM ledger_served_digests WHERE ledger_id = ?1
              ORDER BY ordinal",
            ledger_id,
            |row| {
                receipts.push((row.get(0)?, row.get(1)?));
                Ok(())
            },
        )
        .expect("the receipts' digests");
        (held.projection, root, receipts)
    }

    /// Whatever a ledger does between writes — letters to one run and to
    /// another, a sweep that folds or compacts, mail reset whole — a write
    /// through the store's memory leaves the rows a write with no memory
    /// would, under the root a full digest makes, with each receipt's own
    /// digest true, and a store the next open checks and reads (t-82988).
    #[test]
    fn a_remembered_write_leaves_what_a_whole_write_would() {
        use zerocode_core::orchestration::ResetScope;
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let mut ledger = a_ledger_with_mail(300);
        let mut revision = 0;
        let mut now_ms = 10;
        let mut check = |ledger: &zerocode_core::orchestration::Ledger, step: &str| {
            write_and_compare(
                &connection,
                store.written(),
                ledger,
                (&mut revision, &mut now_ms),
                step,
            );
        };
        check(&ledger, "the first write");
        for at in 0..3 {
            a_letter_to(&mut ledger, 1, 20 + at);
            one_more_letter(&mut ledger, 20 + at);
        }
        check(&ledger, "letters to both runs");
        check(&ledger, "nothing moved");
        let before = ledger.export().messages.len();
        let swept = ledger.sweep_retention(i64::from(u32::MAX) * 1_000);
        assert!(
            ledger.export().messages.len() < before,
            "the sweep took no letter: {swept:?}"
        );
        check(&ledger, "a sweep");
        a_letter_to(&mut ledger, 1, 40);
        check(&ledger, "a letter after the sweep");
        ledger.reset(ResetScope::Messages);
        check(&ledger, "mail reset whole");
        one_more_letter(&mut ledger, 50);
        check(&ledger, "a letter after the reset");
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("the next open checks every witness the writes left");
        let held = read(
            &reopened.connection().expect("read the reopened ledger"),
            "main-ledger",
            zerocode_core::orchestration::PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        assert_eq!(held.projection, ledger.export());
    }

    /// Letters folded out of a run that is still working (the sweep's
    /// `fold_old_letters`) move the run's later letters up: every letter that
    /// leaves its place goes before any letter takes one, so a letter moved
    /// up never meets its own old row under `UNIQUE (ledger_id, run, id)`
    /// (t-82988; the window measurement's sweep found it).
    #[test]
    fn letters_folded_out_of_a_working_run_move_up_row_by_row() {
        let store = a_store();
        let written = WrittenLedgers::default();
        let mut ledger = a_ledger_with_mail(120);
        let busy = ledger.runs()[0].id.clone();
        ledger
            .create_task(
                &busy,
                "s".to_string(),
                "still working".to_string(),
                Vec::new(),
                None,
                3,
            )
            .expect("a working task");
        let first = ledger.export_marked();
        write_remembered(&store, &written, "one", 0, 1, (&first).into(), 10)
            .expect("the first write");

        // The writer's last word stays and moves up to the run's first place.
        let swept = ledger.sweep_retention(i64::from(u32::MAX) * 1_000);
        assert!(
            swept.letters_folded > 0 && swept.runs == 0,
            "the sweep folded no letter out of a working run: {swept:?}"
        );
        let folded = ledger.export_marked();
        assert_eq!(
            folded.projection().messages[0].id,
            first.projection().messages[119].id,
            "the last word did not move up"
        );
        write_remembered(&store, &written, "one", 1, 2, (&folded).into(), 11)
            .expect("the folded write");
        let (rows, root, _) = what_the_store_holds(&store, "one");
        assert_eq!(rows, *folded.projection());
        assert_eq!(root, generation_two_root(folded.projection()).to_vec());
    }

    /// A memory whose write the transaction rolled back is not trusted: the
    /// head never moved to the revision it describes, and the next write
    /// starts again from the digests stored beside the rows (t-82988).
    #[test]
    fn a_memory_of_a_write_that_rolled_back_is_not_trusted() {
        let mut store = a_store();
        let written = WrittenLedgers::default();
        let mut ledger = a_ledger_with_mail(60);
        let export = ledger.export_marked();
        write_remembered(&store, &written, "one", 0, 1, (&export).into(), 10)
            .expect("the first write");

        one_more_letter(&mut ledger, 11);
        let lost = ledger.export_marked();
        let transaction = store.transaction().expect("a transaction");
        write_remembered(&transaction, &written, "one", 1, 2, (&lost).into(), 11)
            .expect("it writes inside");
        transaction.rollback().expect("and is rolled back");

        a_letter_to(&mut ledger, 1, 12);
        let kept = ledger.export_marked();
        write_remembered(&store, &written, "one", 1, 2, (&kept).into(), 12)
            .expect("the write after the rollback");
        let (rows, root, _) = what_the_store_holds(&store, "one");
        assert_eq!(rows, *kept.projection());
        assert_eq!(root, generation_two_root(kept.projection()).to_vec());
    }

    /// A store generation one wrote — dense ordinals, a JSON digest per
    /// table — opens with its witnesses checked, reads back the ledger it
    /// holds, and the first write that moves a family lays that family out
    /// by run; from then on a letter is one row (t-82988).
    #[test]
    fn a_store_generation_one_wrote_opens_checked_and_moves_to_rows() {
        const LETTERS: usize = 120;
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let mut ledger = a_ledger_with_mail(LETTERS);
        for at in 0..3 {
            a_letter_to(&mut ledger, 1, 3 + at);
        }
        let projection = ledger.export();
        write(&connection, "main-ledger", 0, 1, &projection, 10).expect("the ledger");
        as_generation_one_wrote_it(&connection, "main-ledger", &projection);
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("generation one's witnesses are checked and pass");
        let connection = reopened.connection().expect("reopened connection");
        let (rows, root, _) = what_the_store_holds(&connection, "main-ledger");
        assert_eq!(rows, projection);
        assert_eq!(root, generation_two_root(&projection).to_vec());

        a_letter_to(&mut ledger, 1, 20);
        let moved = ledger.export_marked();
        write_remembered(
            &connection,
            reopened.written(),
            "main-ledger",
            1,
            2,
            (&moved).into(),
            20,
        )
        .expect("the first write after the upgrade");
        let (rows, _, _) = what_the_store_holds(&connection, "main-ledger");
        assert_eq!(rows, *moved.projection());
        let second_run_starts: i64 = connection
            .query_row(
                "SELECT MIN(ordinal) FROM ledger_messages
                  WHERE ledger_id = 'main-ledger' AND run = ?1",
                [&moved.projection().runs[1].id],
                |row| row.get(0),
            )
            .expect("the second run's first letter");
        assert_eq!(second_run_starts, 1 << RUN_ROW_BITS, "laid out by run");

        count_letter_rows(&connection);
        a_letter_to(&mut ledger, 0, 21);
        write_remembered(
            &connection,
            reopened.written(),
            "main-ledger",
            2,
            3,
            (&ledger.export_marked()).into(),
            21,
        )
        .expect("a letter after the move");
        assert_eq!(letter_rows_touched(&connection), (1, 0, 0));
    }

    /// [`a_ledger_where_order_is_load_bearing`] with a run ahead of its first,
    /// holding a row of its own in each of the eight tables a run owns rows
    /// in, so the fixture's rows lie above that run's on disk.
    fn a_ledger_with_rows_in_two_runs() -> LedgerProjectionV1 {
        let mut projection = a_ledger_where_order_is_load_bearing();
        macro_rules! a_row_of_the_first_run {
            ($($table:ident),+) => {$(
                let mut row = projection.$table[0].clone();
                row.run = "run-0".to_string();
                projection.$table.insert(0, row);
            )+};
        }
        a_row_of_the_first_run!(
            tasks,
            dispatches,
            workers,
            attachments,
            gates,
            messages,
            inboxes,
            acked
        );
        // An attachment is unique by its home and dispatch, across runs.
        projection.attachments[0].dispatch = "dp-of-the-first-run".to_string();
        let mut run = projection.runs[1].clone();
        run.id = "run-0".to_string();
        projection.runs.insert(0, run);
        projection
    }

    /// The first write after a store of generation one opens lays out all
    /// eight tables a run owns rows in by run, at once, whether or not a row
    /// of that table moved: the open took their digests, so none of them can
    /// say it is unchanged. The tables no run owns stay in place (t-85378,
    /// review t-85335 P3-3).
    #[test]
    fn the_first_write_over_generation_one_rewrites_all_eight_run_tables_by_run() {
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let projection = a_ledger_with_rows_in_two_runs();
        write(&connection, "main-ledger", 0, 1, &projection, 10).expect("the ledger");
        as_generation_one_wrote_it(&connection, "main-ledger", &projection);
        let by_run = || Family::ALL.into_iter().filter(|family| family.by_run());
        for family in by_run() {
            let second_run_starts: i64 = connection
                .query_row(
                    &format!(
                        "SELECT MIN(ordinal) FROM {} WHERE run = 'run-2'",
                        family.table().name()
                    ),
                    [],
                    |row| row.get(0),
                )
                .expect("the second run's first row");
            assert_eq!(second_run_starts, 1, "{family:?} lies densely");
        }
        drop(connection);
        drop(store);

        let reopened = crate::workflow_store::WorkflowStore::open(&path)
            .expect("generation one's witnesses are checked and pass");
        let connection = reopened.connection().expect("reopened connection");
        let before = write_work_here();
        write_remembered(
            &connection,
            reopened.written(),
            "main-ledger",
            1,
            2,
            (&projection).into(),
            20,
        )
        .expect("the first write after the upgrade");
        let spent = write_work_here().since(before);

        for family in by_run() {
            let second_run_starts: i64 = connection
                .query_row(
                    &format!(
                        "SELECT MIN(ordinal) FROM {} WHERE run = 'run-2'",
                        family.table().name()
                    ),
                    [],
                    |row| row.get(0),
                )
                .expect("the second run's first row");
            assert_eq!(second_run_starts, 1 << RUN_ROW_BITS, "{family:?} by run");
        }
        let run_owned: usize = by_run().map(|family| family.rows(&projection)).sum();
        assert!(
            spent.rows_written >= run_owned as u64,
            "{spent:?} wrote fewer rows than the {run_owned} the eight tables hold"
        );
        let (rows, root, _) = what_the_store_holds(&connection, "main-ledger");
        assert_eq!(rows, projection);
        assert_eq!(root, generation_two_root(&projection).to_vec());
        drop(connection);
        drop(reopened);
        crate::workflow_store::WorkflowStore::open(&path)
            .expect("the next open checks what the move left");
    }

    /// One write through the store's memory, and what it left checked against
    /// what a write with no memory would leave.
    fn write_and_compare(
        connection: &Connection,
        written: &WrittenLedgers,
        ledger: &zerocode_core::orchestration::Ledger,
        (revision, now_ms): (&mut u64, &mut i64),
        step: &str,
    ) -> WriteWork {
        let export = ledger.export_marked();
        let before = write_work_here();
        write_remembered(
            connection,
            written,
            "main-ledger",
            *revision,
            *revision + 1,
            (&export).into(),
            *now_ms,
        )
        .unwrap_or_else(|why| panic!("{step}: the write was refused: {why:?}"));
        let spent = write_work_here().since(before);
        *revision += 1;
        *now_ms += 1;
        let (rows, root, receipts) = what_the_store_holds(connection, "main-ledger");
        assert_eq!(rows, *export.projection(), "{step}: the rows");
        assert_eq!(
            root,
            generation_two_root(export.projection()).to_vec(),
            "{step}: the root"
        );
        let receipts_digests: ReceiptDigests = served_row_digests(&rows.served)
            .into_iter()
            .enumerate()
            .map(|(at, digest)| (ordinal(at).expect("an ordinal"), digest.to_vec()))
            .collect();
        assert_eq!(receipts, receipts_digests, "{step}: the receipts' digests");
        spent
    }

    /// A store opened, its rows read and a ledger built from them, its lists
    /// told to the store's memory: where a window stands before its first
    /// write. Answers the ledger, and the revision it stands at.
    fn a_ledger_opened_from(
        store: &crate::workflow_store::WorkflowStore,
        connection: &Connection,
    ) -> (zerocode_core::orchestration::Ledger, u64) {
        let held = read(
            connection,
            "main-ledger",
            zerocode_core::orchestration::PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        let ledger =
            zerocode_core::orchestration::Ledger::rebuild(held.projection).expect("a sound ledger");
        assert!(
            store
                .written()
                .adopt_lists("main-ledger", &ledger.export_marked()),
            "these lists hold the rows the open digested"
        );
        (ledger, held.revision)
    }

    /// A ledger with rows in every table, saved and opened again, gives its
    /// lists the digests the open made, and the write after it leaves what a
    /// whole write would (t-85378 r2).
    #[test]
    fn a_ledger_with_every_table_takes_what_its_open_digested() {
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let seeded = a_ledger_with_every_table(60, 50);
        let projection = seeded.export();
        for (table, rows) in [
            ("runs", projection.runs.len()),
            ("tasks", projection.tasks.len()),
            ("dispatches", projection.dispatches.len()),
            ("workers", projection.workers.len()),
            ("attachments", projection.attachments.len()),
            ("gates", projection.gates.len()),
            ("messages", projection.messages.len()),
            ("inboxes", projection.inboxes.len()),
            ("acked", projection.acked.len()),
            ("bound", projection.bound.len()),
            ("served", projection.served.len()),
        ] {
            assert!(rows > 0, "the fixture holds no {table}");
        }
        write(&connection, "main-ledger", 0, 1, &projection, 10).expect("the ledger");
        drop(connection);
        drop(store);

        let store = crate::workflow_store::WorkflowStore::open(&path).expect("the open");
        let connection = store.connection().expect("ledger connection");
        // The helper asserts that the lists took what the open digested.
        let (mut ledger, mut revision) = a_ledger_opened_from(&store, &connection);
        a_letter_to(&mut ledger, 1, 20);
        let mut now_ms = 20;
        let spent = write_and_compare(
            &connection,
            store.written(),
            &ledger,
            (&mut revision, &mut now_ms),
            "the first write",
        );
        assert!(spent.rows_digested < 60, "{spent:?}");
    }

    /// From the first write after an open on, whatever a ledger does — nothing,
    /// a letter, a seat on a run's row, a new run, a binding, a sweep, a reset —
    /// a write leaves what a write with no memory would, and digests only what
    /// moved (t-85378).
    #[test]
    fn a_write_after_an_open_leaves_what_a_whole_write_would() {
        use zerocode_core::orchestration::ResetScope;
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let mut seeded = a_ledger_with_mail(300);
        a_letter_to(&mut seeded, 1, 3);
        write(&connection, "main-ledger", 0, 1, &seeded.export(), 10).expect("the ledger");
        drop(connection);
        drop(store);

        let store = crate::workflow_store::WorkflowStore::open(&path).expect("the open");
        let connection = store.connection().expect("ledger connection");
        let (mut ledger, mut revision) = a_ledger_opened_from(&store, &connection);
        let mut now_ms = 20;
        let written = store.written();
        macro_rules! step {
            ($step:literal) => {
                write_and_compare(
                    &connection,
                    written,
                    &ledger,
                    (&mut revision, &mut now_ms),
                    $step,
                )
            };
        }
        let spent = step!("the first write, nothing moved");
        assert_eq!(
            (spent.rows_digested, spent.rows_written),
            (0, 0),
            "nothing moved, and nothing was digested or written"
        );

        one_more_letter(&mut ledger, 21);
        let spent = step!("a letter");
        assert!(
            spent.rows_digested < 30,
            "one letter digested {spent:?} of a ledger of 300"
        );

        let first_run = ledger.runs()[0].id.clone();
        ledger
            .seat_coordinator(&first_run, "team-a/%0", None, 22)
            .expect("a seat");
        let spent = step!("a seat, on a run's own row");
        assert!(spent.rows_written >= 1, "the run's row moved: {spent:?}");

        ledger.create_run("another", 23);
        step!("a new run");

        // A caller's binding has no verb of its own here, so the ledger is
        // rebuilt around one, as a boot's would be: new lists, the same rows.
        let mut rows = ledger.export();
        rows.bound.push(zerocode_core::orchestration::BoundRow {
            caller: Text::from("caller-a"),
            run: first_run,
        });
        ledger = zerocode_core::orchestration::Ledger::rebuild(rows).expect("a binding");
        step!("a binding");
        let mut rows = ledger.export();
        rows.bound[0].run = ledger.runs()[1].id.clone();
        ledger = zerocode_core::orchestration::Ledger::rebuild(rows).expect("a moved binding");
        step!("the binding moved");

        let before = ledger.export().messages.len();
        let swept = ledger.sweep_retention(i64::from(u32::MAX) * 1_000);
        assert!(
            ledger.export().messages.len() < before,
            "the sweep took no letter: {swept:?}"
        );
        step!("a sweep");
        ledger.reset(ResetScope::Messages);
        step!("mail reset whole");
        one_more_letter(&mut ledger, 50);
        step!("a letter after the reset");
        drop(connection);
        drop(store);

        let reopened =
            crate::workflow_store::WorkflowStore::open(&path).expect("the next open checks it");
        let held = read(
            &reopened.connection().expect("read the reopened ledger"),
            "main-ledger",
            zerocode_core::orchestration::PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        assert_eq!(held.projection, ledger.export());
    }

    /// A row of a family no list stamps is digested when it moves and only
    /// then, and two writes of the same rows digest neither (t-85378, review
    /// t-85335 P3-5).
    #[test]
    fn a_run_row_is_digested_only_when_it_moves() {
        let store = a_store();
        let written = WrittenLedgers::default();
        let mut ledger = a_ledger_with_mail(10);
        let write_it = |ledger: &zerocode_core::orchestration::Ledger, revision: u64| {
            let before = write_work_here();
            write_remembered(
                &store,
                &written,
                "main-ledger",
                revision,
                revision + 1,
                (&ledger.export_marked()).into(),
                10 + revision as i64,
            )
            .expect("the write");
            write_work_here().since(before)
        };
        let whole = write_it(&ledger, 0);
        assert!(whole.rows_digested > 2, "{whole:?}");
        assert_eq!(write_it(&ledger, 1).rows_digested, 0, "nothing moved");
        let run = ledger.runs()[1].id.clone();
        ledger
            .seat_coordinator(&run, "team-a/%0", None, 20)
            .expect("a seat");
        assert_eq!(
            write_it(&ledger, 2).rows_digested,
            1,
            "one run's row moved, and no list did"
        );
    }

    /// The memory takes a ledger's lists only when the ledger exports the very
    /// rows its open digested, and only once. Anything else keeps the memory as
    /// it was, and the first write digests as it always did (t-85378).
    #[test]
    fn lists_that_do_not_hold_the_rows_the_open_digested_are_not_taken() {
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let mut seeded = a_ledger_with_mail(50);
        let same = seeded.export_marked();
        write(&connection, "main-ledger", 0, 1, same.projection(), 10).expect("the ledger");
        drop(connection);
        drop(store);

        let store = crate::workflow_store::WorkflowStore::open(&path).expect("the open");
        assert!(
            !store.written().adopt_lists("another-ledger", &same),
            "a ledger the memory does not hold"
        );
        one_more_letter(&mut seeded, 11);
        assert!(
            !store
                .written()
                .adopt_lists("main-ledger", &seeded.export_marked()),
            "a ledger that has moved since the read"
        );
        assert!(
            !store.written().adopt_lists("main-ledger", &same),
            "the rows the open read are let go after one look"
        );

        // None of those left the memory believing anything: the write digests
        // the whole ledger, and leaves what a whole write would.
        let connection = store.connection().expect("ledger connection");
        let (mut revision, mut now_ms) = (1, 20);
        let spent = write_and_compare(
            &connection,
            store.written(),
            &seeded,
            (&mut revision, &mut now_ms),
            "the first write",
        );
        assert!(spent.rows_digested > 50, "{spent:?}");
    }

    /// A store can hold acknowledgements in an order a rebuilt ledger does not
    /// export: a rebuild places them by run, inbox and number. Those rows are
    /// not the rows the open digested, so the first write brings them into the
    /// ledger's order as it always did (t-85378).
    #[test]
    fn rows_a_rebuild_puts_in_another_order_are_written_in_the_ledgers_order() {
        let (_root, path, store) = a_current_store();
        let connection = store.connection().expect("ledger connection");
        let mut projection = a_ledger_with_mail(100).export();
        let run = projection.runs[0].id.clone();
        projection.inboxes.insert(
            0,
            InboxRow {
                run: run.clone(),
                address: "worker:w-other".to_string(),
                pending: Vec::new(),
                open: None,
            },
        );
        // The inbox comes first and its acknowledgement last.
        let delivery = format!("d-{}", projection.next_id);
        projection.next_id += 1;
        projection.acked.push(AckedRow {
            run,
            address: "worker:w-other".to_string(),
            delivery,
            messages: None,
            seq: 0,
            current: true,
        });
        write(&connection, "main-ledger", 0, 1, &projection, 10).expect("the ledger");
        drop(connection);
        drop(store);

        let store = crate::workflow_store::WorkflowStore::open(&path).expect("the open");
        let connection = store.connection().expect("ledger connection");
        let held = read(
            &connection,
            "main-ledger",
            zerocode_core::orchestration::PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        let ledger = zerocode_core::orchestration::Ledger::rebuild(held.projection.clone())
            .expect("a sound ledger");
        let export = ledger.export_marked();
        assert_ne!(
            *export.projection(),
            held.projection,
            "the fixture no longer differs in order"
        );
        assert!(
            !store.written().adopt_lists("main-ledger", &export),
            "these lists do not hold the rows read, in that order"
        );
        let (mut revision, mut now_ms) = (1, 20);
        write_and_compare(
            &connection,
            store.written(),
            &ledger,
            (&mut revision, &mut now_ms),
            "the first write",
        );
    }

    /// The revision a writer expects is the revision it gets, or nothing.
    #[test]
    fn a_write_against_a_revision_that_moved_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let refused = write(&store, "one", 0, 2, &projection, 11).expect_err("must refuse");
        assert!(matches!(refused, EffectJournalError::RevisionMismatch));

        // And the ledger that is there is still the first one.
        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.revision, 1);
    }

    /// A ledger that is not there is only written when nobody expected one.
    #[test]
    fn a_first_write_that_expected_an_earlier_revision_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        let refused = write(&store, "one", 1, 2, &projection, 10).expect_err("must refuse");
        assert!(matches!(refused, EffectJournalError::RevisionMismatch));
        assert_eq!(read(&store, "one", 1).expect("it reads"), None);
    }

    /// Time does not run backwards on a ledger.
    #[test]
    fn a_write_stamped_before_the_one_already_there_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");
        let refused = write(&store, "one", 1, 2, &projection, 9).expect_err("must refuse");
        assert!(matches!(refused, EffectJournalError::TimestampRegression));
    }

    /// A head that disagrees with its own rows is not read as if it agreed.
    #[test]
    fn a_head_whose_byte_count_disagrees_with_the_rows_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");
        store
            .execute(
                "UPDATE orchestration_ledger_heads SET bytes_held = bytes_held + 1",
                [],
            )
            .expect("the tamper");

        let refused = read(&store, "one", projection.schema).expect_err("must refuse");
        assert!(matches!(refused, EffectJournalError::Corrupt));
    }

    /// Rows that are SITTING in one order are read back in the order the
    /// column says.
    ///
    /// Every other test here writes its rows in ordinal order, so the order
    /// the pages happen to hold and the order the column names are the same
    /// number — and a read that dropped `ORDER BY` would pass all of them
    /// while being wrong. This one puts the rows in physically backwards, so
    /// the two orders disagree and only the column can be right.
    #[test]
    fn rows_lying_in_one_order_are_read_back_in_the_order_the_column_names() {
        let store = a_store();
        store
            .execute(
                "INSERT INTO orchestration_ledger_heads (
                    ledger_id, revision, next_id, bytes_held, updated_at_ms
                 ) VALUES ('one', 1, 9, 0, 10)",
                [],
            )
            .expect("a head");
        // Written second-then-first, and numbered the other way round.
        for (ordinal, id) in [(1_i64, "run-second"), (0, "run-first")] {
            store
                .execute(
                    "INSERT INTO ledger_runs (ledger_id, ordinal, id, name, created_ms)
                     VALUES ('one', ?1, ?2, '', 1)",
                    params![ordinal, id],
                )
                .expect("a run");
        }
        store
            .execute(
                "INSERT INTO ledger_inboxes (ledger_id, ordinal, run, address, open_delivery)
                 VALUES ('one', 0, 'run-first', '%1', NULL)",
                [],
            )
            .expect("an inbox");
        for (ordinal, message) in [(1_i64, "m-second"), (0, "m-first")] {
            store
                .execute(
                    "INSERT INTO ledger_inbox_pending (
                        ledger_id, inbox_ordinal, ordinal, message
                     ) VALUES ('one', 0, ?1, ?2)",
                    params![ordinal, message],
                )
                .expect("a pending message");
        }

        let held = read(&store, "one", 1)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(
            held.projection
                .runs
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-first", "run-second"],
            "the runs came back in the order they were lying in"
        );
        assert_eq!(
            held.projection.inboxes[0].pending,
            vec!["m-first".to_string(), "m-second".to_string()],
            "the queue came back in the order it was lying in"
        );
    }

    /// A write that never commits leaves the ledger that was already there.
    ///
    /// `write` takes a connection rather than opening its own transaction, so
    /// this is the promise it makes to whoever owns the transaction: nothing
    /// it does stands on its own. A store that quietly committed the rows
    /// while the caller's transaction rolled back would hold a ledger nobody
    /// decided to write.
    #[test]
    fn a_write_that_is_rolled_back_leaves_the_ledger_that_was_there() {
        let mut store = a_store();
        let first = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &first, 10).expect("it writes");

        let transaction = store.transaction().expect("a transaction");
        let mut second = first.clone();
        second.messages.clear();
        second.next_id = 99;
        write(&transaction, "one", 1, 2, &second, 11).expect("it writes inside");
        transaction.rollback().expect("and is rolled back");

        let held = read(&store, "one", first.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, first, "the rolled-back write stood anyway");
        assert_eq!(held.revision, 1);
    }

    /// A selective write that fails after touching its changed table leaves
    /// the previous projection whole when the caller rolls its transaction
    /// back. This is the same contract as the runtime's Immediate boundary,
    /// exercised on the row-level path itself: the changed receipt's old row
    /// is already deleted when its new row is refused (t-82988).
    #[test]
    fn a_selective_write_that_fails_leaves_the_previous_ledger_whole() {
        let mut store = a_store();
        let written = WrittenLedgers::default();
        let first = a_ledger_where_order_is_load_bearing();
        write_remembered(&store, &written, "one", 0, 1, (&first).into(), 10).expect("it writes");
        store
            .execute_batch(
                "CREATE TRIGGER fail_served_insert
                    AFTER INSERT ON ledger_served
                    BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END;",
            )
            .expect("the receipt fault");

        let mut second = first.clone();
        second.served[0].request = Text::from("changed request");
        let transaction = store.transaction().expect("a transaction");
        assert!(matches!(
            write_remembered(&transaction, &written, "one", 1, 2, (&second).into(), 11),
            Err(EffectJournalError::Database)
        ));
        transaction.rollback().expect("the failed write rolls back");
        store
            .execute_batch("DROP TRIGGER fail_served_insert;")
            .expect("remove the receipt fault");

        let held = read(&store, "one", first.schema)
            .expect("the old ledger still reads")
            .expect("it is there");
        assert_eq!(held.projection, first);
        assert_eq!(held.revision, 1);
    }

    /// A database that will not take writes is told so, not half written.
    #[test]
    fn a_write_into_a_database_that_refuses_writes_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        store
            .execute_batch("PRAGMA query_only = ON;")
            .expect("a database that will not be written");
        let mut second = projection.clone();
        second.next_id = 99;
        let refused = write(&store, "one", 1, 2, &second, 11).expect_err("must refuse");
        assert!(
            matches!(refused, EffectJournalError::Database),
            "{refused:?}"
        );

        store
            .execute_batch("PRAGMA query_only = OFF;")
            .expect("writes again");
        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, projection, "the refused write left a mark");
    }

    /// A word this window does not know is refused, not guessed at.
    ///
    /// The columns holding an enum carry the word the type itself writes, and
    /// nothing in the schema repeats that list — so this is the door that
    /// catches a file whose status or kind was edited into something no
    /// version of this window ever wrote.
    #[test]
    fn a_word_this_window_does_not_know_is_refused_rather_than_guessed() {
        for (table, column) in [
            ("ledger_tasks", "status"),
            ("ledger_messages", "kind"),
            ("ledger_messages", "priority"),
            ("ledger_gates", "status"),
        ] {
            let store = a_store();
            let projection = a_ledger_where_order_is_load_bearing();
            write(&store, "one", 0, 1, &projection, 10).expect("it writes");
            store
                .execute(
                    &format!("UPDATE {table} SET {column} = 'not-a-word-this-window-writes'"),
                    [],
                )
                .expect("the tamper");

            let refused = read(&store, "one", projection.schema).expect_err("must refuse");
            assert!(
                matches!(refused, EffectJournalError::Corrupt),
                "{table}.{column}: {refused:?}"
            );
        }
    }

    /// Every word the ledger has for a worker survives the disk.
    ///
    /// The column is TEXT and the spelling is the enum's own serialisation, so
    /// a new state needs no schema change — which is exactly why nothing would
    /// have failed had one been added and never stored. This walks
    /// [`WorkerState::ALL`], so the day a word is added it is either written
    /// and read back or this test says so.
    #[test]
    fn every_worker_state_the_ledger_knows_survives_a_round_trip() {
        use zerocode_core::orchestration::WorkerState;

        for state in WorkerState::ALL {
            let store = a_store();
            let mut projection = a_ledger_where_order_is_load_bearing();
            for worker in &mut projection.workers {
                worker.state = state;
            }
            write(&store, "one", 0, 1, &projection, 10).expect("it writes");
            let read_back = read(&store, "one", projection.schema)
                .expect("it reads")
                .expect("a ledger");
            assert!(
                read_back
                    .projection
                    .workers
                    .iter()
                    .all(|worker| worker.state == state),
                "{} did not survive the disk",
                state.as_str()
            );
        }
    }

    /// A receipt that is neither one shape nor the other is refused.
    ///
    /// The schema states the pairing — a renderer with no inline answer, an
    /// inline answer with no renderer — because that is a shape a database can
    /// know. This is the other half: a row that got past the pairing by being
    /// edited into a renderer this window has never heard of.
    #[test]
    fn a_receipt_row_this_window_cannot_read_is_refused() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");
        store
            .execute(
                "UPDATE ledger_served SET renderer = 'check-v2' WHERE renderer IS NOT NULL",
                [],
            )
            .expect("the tamper");

        let refused = read(&store, "one", projection.schema).expect_err("must refuse");
        assert!(
            matches!(refused, EffectJournalError::Corrupt),
            "{refused:?}"
        );
    }

    /// The verb on a receipt and the head's verb tallies (t-6742) cross the
    /// store whole; a store written before either — its head counting bytes
    /// without them — reads back as "unknown" and "nothing counted" rather
    /// than corrupt; and a tallies document this window cannot read is
    /// refused like any other column.
    #[test]
    fn served_verbs_and_verb_tallies_cross_the_store_and_older_heads_read_empty() {
        let store = a_store();
        let mut projection = a_ledger_where_order_is_load_bearing();
        projection.served[0].verb = Some("check".to_string());
        projection.served[2].verb = Some("run-use".to_string());
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");
        let held = read(&store, "one", projection.schema)
            .expect("it reads")
            .expect("and is there");
        assert_eq!(held.projection, projection);
        assert_eq!(
            held.projection
                .served
                .iter()
                .map(|row| row.verb.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("check"), None, Some("run-use")]
        );
        // A row without a verb digests as it always did — the pin below
        // (`canonical_populated_fixture_pins_table_digest_format_generation`)
        // is the proof for the whole fixture; this is the row-level half.
        let mut bare = projection.served[0].clone();
        bare.verb = None;
        let canonical = a_ledger_where_order_is_load_bearing();
        assert_eq!(
            served_row_digest(&bare),
            served_row_digest(&canonical.served[0])
        );
        assert_ne!(
            served_row_digest(&projection.served[0]),
            served_row_digest(&bare)
        );
        assert_eq!(held.projection.verb_tallies, projection.verb_tallies);

        // An older store: no verb column values, no tallies, and a head that
        // never counted their bytes.
        let uncounted: u64 = projection
            .served
            .iter()
            .map(|row| row.verb.as_ref().map_or(0, |verb| verb.len() as u64))
            .sum::<u64>()
            + projection
                .verb_tallies
                .iter()
                .map(|row| row.verb.len() as u64)
                .sum::<u64>();
        store
            .execute_batch(&format!(
                "UPDATE ledger_served SET verb = NULL;
                 UPDATE orchestration_ledger_heads
                    SET verb_tallies = NULL, bytes_held = bytes_held - {uncounted};"
            ))
            .expect("an older store's shape");
        let older = read(&store, "one", projection.schema)
            .expect("an older store reads")
            .expect("and is there");
        assert!(older.projection.served.iter().all(|row| row.verb.is_none()));
        assert!(older.projection.verb_tallies.is_empty());

        store
            .execute(
                "UPDATE orchestration_ledger_heads SET verb_tallies = 'not a document'",
                [],
            )
            .expect("the tamper");
        assert!(matches!(
            read(&store, "one", projection.schema).expect_err("must refuse"),
            EffectJournalError::Corrupt
        ));
    }

    /// A row cannot claim a parent that is not there.
    #[test]
    fn a_child_row_with_no_parent_is_refused_by_the_database() {
        let store = a_store();
        let projection = a_ledger_where_order_is_load_bearing();
        write(&store, "one", 0, 1, &projection, 10).expect("it writes");

        let orphaned = store.execute(
            "INSERT INTO ledger_inbox_pending (ledger_id, inbox_ordinal, ordinal, message)
             VALUES ('one', 404, 0, 'm-1')",
            [],
        );
        assert!(orphaned.is_err(), "a pending row with no inbox was taken");

        let elsewhere = store.execute(
            "INSERT INTO ledger_runs (ledger_id, ordinal, id, name, created_ms)
             VALUES ('no-such-ledger', 0, 'run-1', 'name', 1)",
            [],
        );
        assert!(elsewhere.is_err(), "a run with no head was taken");
    }

    /// One database, two ledgers, and neither is the other.
    #[test]
    fn two_ledgers_in_one_database_do_not_read_each_other() {
        let store = a_store();
        let first = a_ledger_where_order_is_load_bearing();
        let mut second = first.clone();
        second.messages.clear();
        second.inboxes.clear();
        second.served.clear();
        second.acked.clear();
        second.next_id = 7;
        write(&store, "one", 0, 1, &first, 10).expect("it writes");
        write(&store, "two", 0, 1, &second, 10).expect("it writes");

        assert_eq!(
            read(&store, "one", first.schema)
                .expect("it reads")
                .expect("it is there")
                .projection,
            first
        );
        assert_eq!(
            read(&store, "two", second.schema)
                .expect("it reads")
                .expect("it is there")
                .projection,
            second
        );
    }
}
