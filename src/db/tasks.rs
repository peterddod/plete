//! The task tables (schema v1, v3, v4, v5, v6): a task, where its agent
//! runs, the worktrees it holds, its agent sessions, its PR history, what its
//! parent asked of it and heard back from it, and, for the tree under the
//! assistant, what each node may do, may spend and whether it may run.

// The tasks milestone is the first caller; until it lands only the tests here
// use most of this.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::Database;
use crate::config::PrMode;
use crate::placement::Placement;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Work,
    /// The global assistant: there is one, and it is kept out of the tasks
    /// list; see [`crate::assistant`].
    Assistant,
    /// The setup agent (`plete setup`): there is one, kept out of the tasks
    /// list like the assistant; see [`crate::setup`].
    Setup,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskKind::Work => "work",
            TaskKind::Assistant => "assistant",
            TaskKind::Setup => "setup",
        }
    }

    fn parse(s: &str) -> rusqlite::Result<Self> {
        match s {
            "work" => Ok(TaskKind::Work),
            "assistant" => Ok(TaskKind::Assistant),
            // Rows from before v16; the migration converts them, this is belt
            // and braces.
            "manager" => Ok(TaskKind::Work),
            "setup" => Ok(TaskKind::Setup),
            other => Err(bad_enum("kind", other)),
        }
    }
}

/// Which of the config's per-kind keys a task takes: its kind's, with a
/// planner (a task started as the `planner` profile) taking the managers' keys
/// (`[models] manager`, `[permissions.manager]`, `[messages] render.managers`),
/// as every manager now is one. Those keys go with the next release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Assistant,
    Planner,
    Work,
    Setup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Active,
    /// Worktrees removed to free the disk; enough kept to bring them back.
    Archived,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Active => "active",
            TaskState::Archived => "archived",
        }
    }

    fn parse(s: &str) -> rusqlite::Result<Self> {
        match s {
            "active" => Ok(TaskState::Active),
            "archived" => Ok(TaskState::Archived),
            other => Err(bad_enum("state", other)),
        }
    }
}

/// Whether a task may run. Ordered by severity: a node's effective state is
/// the most severe over itself and its ancestors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RunState {
    Run,
    /// Nothing new starts or is handed over; what runs finishes its turn.
    Paused,
    /// Its agent is ended and never restarted on its own.
    Stopped,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            RunState::Run => "run",
            RunState::Paused => "paused",
            RunState::Stopped => "stopped",
        }
    }

    fn parse(s: &str) -> rusqlite::Result<Self> {
        match s {
            "run" => Ok(RunState::Run),
            "paused" => Ok(RunState::Paused),
            "stopped" => Ok(RunState::Stopped),
            other => Err(bad_enum("run state", other)),
        }
    }
}

/// Who paused or stopped a task (`tasks.run_state_by`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setter {
    User,
    Root,
    /// plete, when the task's subtree used up its budget.
    Budget,
    /// A manager above the task, or the task itself, by id.
    Node(String),
}

impl Setter {
    pub fn as_str(&self) -> &str {
        match self {
            Setter::User => "user",
            Setter::Root => "root",
            Setter::Budget => "budget",
            Setter::Node(id) => id,
        }
    }

    /// Task ids are uuids, so no id reads as one of the words.
    pub fn parse(s: &str) -> Self {
        match s {
            "user" => Setter::User,
            "root" => Setter::Root,
            "budget" => Setter::Budget,
            id => Setter::Node(id.to_string()),
        }
    }
}

/// What a task told its parent with `plete report`, or, as `Status`, what
/// plete told the parent about it on its own (waiting, idle, ended).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ReportKind {
    Progress,
    Done,
    Blocked,
    Question,
    /// plete's, never the task's: not offered to `plete report`.
    #[value(skip)]
    Status,
}

impl ReportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReportKind::Progress => "progress",
            ReportKind::Done => "done",
            ReportKind::Blocked => "blocked",
            ReportKind::Question => "question",
            ReportKind::Status => "status",
        }
    }

    pub fn parse(s: &str) -> rusqlite::Result<Self> {
        match s {
            "progress" => Ok(ReportKind::Progress),
            "done" => Ok(ReportKind::Done),
            "blocked" => Ok(ReportKind::Blocked),
            "question" => Ok(ReportKind::Question),
            "status" => Ok(ReportKind::Status),
            other => Err(bad_enum("report kind", other)),
        }
    }
}

/// The CHECK constraints keep these out, so seeing one means the index was
/// edited by hand; say which column rather than failing anonymously.
fn bad_enum(column: &str, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("unknown task {column} {value:?}").into(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    /// A uuid; stable for the task's whole life, unlike its name.
    pub id: String,
    /// The task directory's name under `tasks/`. Never changes either:
    /// Claude keys its sessions by the working directory.
    pub slug: String,
    pub name: String,
    pub project: Option<String>,
    pub kind: TaskKind,
    pub state: TaskState,
    pub created_at: i64,
    pub last_activity: i64,
    /// The task this one reports to; `None` for a top-level task. Not
    /// [`TaskSessionRecord::parent_id`], which is a session's.
    pub parent_id: Option<String>,
    /// Where its agent runs; fixed when the task is made.
    pub placement: Placement,
    /// Its own run state; see [`Database::effective_run_state`] for the one
    /// that applies.
    pub run_state: RunState,
    /// Who set a run state other than `Run`; `None` while it runs.
    pub run_state_by: Option<Setter>,
    /// How many active children it may have, below the configured limit.
    pub max_children: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWorktreeRecord {
    /// Assigned by the index; ignored on insert.
    pub id: i64,
    pub task_id: String,
    pub repo_id: String,
    /// The worktree's directory inside the task directory.
    pub dir_name: String,
    /// `None` for a detached checkout.
    pub branch: Option<String>,
    /// The task made the branch, so removing the task may delete it.
    pub created_branch: bool,
    /// Where HEAD was when the worktree was archived.
    pub head_oid: Option<String>,
    /// The ref holding uncommitted work saved at archive time.
    pub stash_ref: Option<String>,
    pub pr_number: Option<u64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSessionRecord {
    pub session_id: String,
    pub task_id: String,
    /// The session this one was cleared or forked from.
    pub parent_id: Option<String>,
    pub name: String,
    pub created_at: i64,
    pub last_activity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskPrRecord {
    pub task_id: String,
    pub repo_id: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// GitHub's state: OPEN, CLOSED or MERGED.
    pub state: String,
    pub is_draft: bool,
    pub additions: u64,
    pub deletions: u64,
    /// GitHub's ISO-8601 timestamp, which sorts as text.
    pub updated_at: String,
}

/// One report, kept after it is delivered: the record a parent's session
/// context and the tasks list read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReportRecord {
    /// Assigned by the index; ignored on insert.
    pub id: i64,
    /// The task it is about.
    pub task_id: String,
    /// The task it went to: the parent, when it was sent.
    pub to_id: String,
    pub kind: ReportKind,
    pub body: String,
    pub at: i64,
    /// An ask the assistant passed to the user; `to_id` stays the
    /// assistant.
    pub needs_user: bool,
    /// The answer to an ask, once given.
    pub answer: Option<String>,
    /// Who answered: the answerer's task id, or `user`.
    pub answered_by: Option<String>,
}

/// What a task's parent asked of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBriefRecord {
    pub task_id: String,
    pub goal: String,
    /// The definition of done.
    pub done_when: Option<String>,
    /// The parent's task id, or `user` when the user made the task.
    pub created_by: String,
}

/// A task's limits and what it has used itself; its subtree's use is
/// [`Database::subtree_used`]. `None`: no limit of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BudgetRow {
    pub max_secs: Option<i64>,
    pub max_turns: Option<i64>,
    pub used_secs: i64,
    pub used_turns: i64,
    /// The last threshold told: 0, 80 or 100 (per cent).
    pub warned: u8,
    /// The task's own budget mode override; `None` inherits.
    pub mode: Option<String>,
    /// How many times the limits grew by auto.
    pub grows: i64,
    /// The limits as a human set them; auto growth is bounded by these.
    pub base_secs: Option<i64>,
    pub base_turns: Option<i64>,
    /// The threshold a classifier was last asked at: 0, 80 or 100.
    pub consulted: u8,
    /// The last classifier decision, as JSON text: one object, which the
    /// writer (the classifier's apply step) and the readers (`task budget`,
    /// `task show`, the TUI) agree on:
    ///
    /// ```text
    /// {"level": 80, "decision": "grow", "by": "+1h", "applied": "+1h",
    ///  "reason": "…", "outcome": "done", "at": 1790000000}
    /// ```
    ///
    /// - `level`: the threshold crossed, 80 or 100.
    /// - `decision`: `grow`, `stop` or `ask`; absent when the call failed.
    /// - `by`: what a `grow` asked for, as `plete task budget` takes it
    ///   (`+1h`, `+20turns`, `+1h,20turns`); only for `grow`.
    /// - `applied`: what was actually added after the minimum step, doubling,
    ///   parent and safety-net clamps, same form; only for `grow`.
    /// - `reason`: at most 300 characters, or the error when it failed. It is
    ///   written from what a task wrote, so readers fence it.
    /// - `outcome`: `done`, `failed` or `skipped`.
    /// - `at`: unix seconds.
    ///
    /// Readers print `decision` (else `outcome`), `by`, `level` and `reason`,
    /// and ignore any other key and any value that is not an object.
    pub last_decision: Option<String>,
    /// Whether the auto-growth limit was told.
    pub net_reported: bool,
    /// Whether the pause its budget made is the classifier's own decision
    /// (stop or ask): a grow of an ancestor does not resume such a task.
    pub held: bool,
}

/// What [`Database::check_budget`] read and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetCheck {
    /// The row as it was before this check.
    pub row: BudgetRow,
    /// What its subtree has used: (seconds, turns).
    pub used: (i64, i64),
    /// The threshold it is at: 0, 80 or 100.
    pub level: u8,
    /// Whether this check recorded `level` as told: no other had.
    pub newly: bool,
    /// The threshold this check claimed a classifier consultation for, when
    /// asked to under `auto`: exactly one of the checks crossing it has it.
    pub consult: Option<u8>,
    /// Whether this check claimed the one report that the row passed the
    /// auto-growth limit (`max_grows` or `max_growth`) and so is `on`.
    pub net_hit: bool,
}

/// The safety net a check under `auto` applies, from `[budget]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Net {
    pub max_grows: i64,
    pub max_growth: i64,
}

impl Net {
    /// Whether `row` may not be grown any more where a threshold of `at`%
    /// was crossed (`used`: seconds, turns): it has grown `max_grows` times,
    /// or a limit that is at `at`% or more used is already `max_growth ×`
    /// the one a human set. A limit that has not crossed does not matter:
    /// a grow has to raise the one that did.
    pub fn spent(self, row: &BudgetRow, used: (i64, i64), at: u8) -> bool {
        let capped = |max: Option<i64>, base: Option<i64>, used: i64| match (max, base.or(max)) {
            (Some(max), Some(base)) => {
                used.saturating_mul(100) / max.max(1) >= i64::from(at)
                    && max >= base.saturating_mul(self.max_growth)
            }
            _ => false,
        };
        row.grows >= self.max_grows
            || capped(row.max_secs, row.base_secs, used.0)
            || capped(row.max_turns, row.base_turns, used.1)
    }
}

/// A move of tasks to a new parent, as rows ([`crate::tasks::plan_move`]
/// plans it): `movers` go under `to`, every node of their subtrees gets the
/// grant planned for it, setters off the new chain of parents are
/// rewritten, and with `deleting`, the task they were under goes: what was
/// reported to it moves to `to`, and what it used is kept. Checked again
/// and written in one go by [`Database::apply_move`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRows {
    pub movers: Vec<String>,
    pub to: String,
    /// The task being deleted; `movers` are all its children.
    pub deleting: Option<String>,
    /// How many active children `to` may have; `None`: no limit.
    pub fan_out: Option<u32>,
    /// The deepest level a task may sit at below the assistant (`[tasks]
    /// max_depth`); `None`: no limit.
    pub max_depth: Option<u32>,
    /// Without `deleting`: the parent the movers were planned under.
    pub from: Option<String>,
    /// Each node of the movers' subtrees: its id, its stored grant as
    /// planned (sorted), and the grant it gets.
    pub grants: Vec<(String, Vec<String>, Vec<String>)>,
    /// Each node held by a setter off the new chain: its id, that setter,
    /// and the one it gets.
    pub setters: Vec<(String, Setter, Setter)>,
}

/// `started_by` of a task the user started.
pub const STARTED_BY_USER: &str = "user";

/// What decides whether a task's own events tell the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotifyFlags {
    /// [`STARTED_BY_USER`], the id of the task that made it, or `None` for
    /// one made before plete kept it.
    pub started_by: Option<String>,
    /// Its done and questions do not notify: `plete task quiet`, from
    /// before `notify`.
    pub quiet: bool,
    /// Set by `plete task notify` or `--notify`, or by the user typing into
    /// the task; `None` while nothing has decided.
    pub notify: Option<bool>,
}

impl NotifyFlags {
    pub fn user_started(&self) -> bool {
        self.started_by.as_deref() == Some(STARTED_BY_USER)
    }

    /// `Some(on)` when the task's state differs from what its starter
    /// gives, for a listing to say so.
    pub fn unusual(&self) -> Option<bool> {
        Some(self.resolved()).filter(|on| *on != self.user_started())
    }

    /// Whether the task's own events tell the user: what was set; else off
    /// if it is quiet; else on for a task the user started.
    pub fn resolved(&self) -> bool {
        match (self.notify, self.quiet) {
            (Some(notify), _) => notify,
            (None, true) => false,
            (None, false) => self.user_started(),
        }
    }
}

const TASK_COLUMNS: &str = "id, slug, name, project, kind, state, created_at, last_activity, \
     parent_id, placement, run_state, run_state_by, max_children";

/// [`TASK_COLUMNS`], each qualified by `alias`, for a query that joins.
fn prefixed_columns(alias: &str) -> String {
    prefixed(TASK_COLUMNS, alias)
}

/// `columns`, a list of them, each prefixed with `alias.`.
fn prefixed(columns: &str, alias: &str) -> String {
    columns
        .split(", ")
        .map(|c| format!("{alias}.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How far up or down the tree a walk goes before it calls the index
/// corrupt: far deeper than any limit plete lets a tree grow to, so only a
/// cycle made by hand reaches it.
const MAX_HOPS: u32 = 64;

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    Ok(TaskRecord {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        project: row.get(3)?,
        kind: TaskKind::parse(&row.get::<_, String>(4)?)?,
        state: TaskState::parse(&row.get::<_, String>(5)?)?,
        created_at: row.get(6)?,
        last_activity: row.get(7)?,
        parent_id: row.get(8)?,
        placement: {
            let value = row.get::<_, String>(9)?;
            Placement::parse(&value).ok_or_else(|| bad_enum("placement", &value))?
        },
        run_state: RunState::parse(&row.get::<_, String>(10)?)?,
        run_state_by: row
            .get::<_, Option<String>>(11)?
            .as_deref()
            .map(Setter::parse),
        max_children: row.get(12)?,
    })
}

const TASK_WORKTREE_COLUMNS: &str = "id, task_id, repo_id, dir_name, branch, created_branch, \
     head_oid, stash_ref, pr_number, created_at";

fn task_worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskWorktreeRecord> {
    Ok(TaskWorktreeRecord {
        id: row.get(0)?,
        task_id: row.get(1)?,
        repo_id: row.get(2)?,
        dir_name: row.get(3)?,
        branch: row.get(4)?,
        created_branch: row.get::<_, i32>(5)? != 0,
        head_oid: row.get(6)?,
        stash_ref: row.get(7)?,
        pr_number: row.get::<_, Option<i64>>(8)?.map(|n| n as u64),
        created_at: row.get(9)?,
    })
}

fn task_session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskSessionRecord> {
    Ok(TaskSessionRecord {
        session_id: row.get(0)?,
        task_id: row.get(1)?,
        parent_id: row.get(2)?,
        name: row.get(3)?,
        created_at: row.get(4)?,
        last_activity: row.get(5)?,
    })
}

fn task_pr_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskPrRecord> {
    Ok(TaskPrRecord {
        task_id: row.get(0)?,
        repo_id: row.get(1)?,
        number: row.get::<_, i64>(2)? as u64,
        title: row.get(3)?,
        url: row.get(4)?,
        state: row.get(5)?,
        is_draft: row.get::<_, i32>(6)? != 0,
        additions: row.get::<_, i64>(7)? as u64,
        deletions: row.get::<_, i64>(8)? as u64,
        updated_at: row.get(9)?,
    })
}

const TASK_REPORT_COLUMNS: &str =
    "id, task_id, to_id, kind, body, at, needs_user, answer, answered_by";

/// The reports that close an ask their task filed before: done, blocked or
/// a question. A progress report (still waiting, say) or plete's own status
/// report does not.
const CLOSES_ASK: &str = "kind IN ('done', 'blocked', 'question')";

/// When report `r` is an open ask: a question or blocked, unanswered, and
/// the asker's last report that closes an ask (the kinds in [`CLOSES_ASK`],
/// spelled out over alias `o`). The one
/// definition every reader of open asks goes through. An archived asker's
/// ask is closed with it: nothing can answer it.
const OPEN_ASK: &str = "r.kind IN ('question', 'blocked') AND r.answer IS NULL AND r.id = \
     (SELECT MAX(o.id) FROM task_reports o WHERE o.task_id = r.task_id \
      AND o.kind IN ('done', 'blocked', 'question')) \
     AND (SELECT t.state FROM tasks t WHERE t.id = r.task_id) <> 'archived'";

fn task_report_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskReportRecord> {
    Ok(TaskReportRecord {
        id: row.get(0)?,
        task_id: row.get(1)?,
        to_id: row.get(2)?,
        kind: ReportKind::parse(&row.get::<_, String>(3)?)?,
        body: row.get(4)?,
        at: row.get(5)?,
        needs_user: row.get(6)?,
        answer: row.get(7)?,
        answered_by: row.get(8)?,
    })
}

/// Report `id` once a guarded update `changed` rows: refused when it
/// changed none, as the ask was no longer what the caller checked.
fn changed_report_in(conn: &Connection, id: i64, changed: usize) -> Result<TaskReportRecord> {
    if changed == 0 {
        bail!("#{id} changed meanwhile; it is no longer yours to act on");
    }
    Ok(conn.query_row(
        &format!("SELECT {TASK_REPORT_COLUMNS} FROM task_reports WHERE id = ?1"),
        params![id],
        task_report_from_row,
    )?)
}

fn insert_task_in(conn: &Connection, task: &TaskRecord) -> Result<()> {
    // A review's slug names its directory and tmux session, and its id
    // what its agent's hooks go by: no task takes either.
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM reviews WHERE slug = ?1 OR id = ?2)",
        params![task.slug, task.id],
        |row| row.get(0),
    )?;
    if taken {
        bail!("{} is the name of a review already", task.slug);
    }
    conn.execute(
        &format!(
            "INSERT INTO tasks ({TASK_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
        ),
        params![
            task.id,
            task.slug,
            task.name,
            task.project,
            task.kind.as_str(),
            task.state.as_str(),
            task.created_at,
            task.last_activity,
            task.parent_id,
            task.placement.as_str(),
            task.run_state.as_str(),
            task.run_state_by.as_ref().map(Setter::as_str),
            task.max_children,
        ],
    )?;
    Ok(())
}

fn get_task_in(conn: &Connection, id: &str) -> Result<Option<TaskRecord>> {
    Ok(conn
        .query_row(
            &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
            params![id],
            task_from_row,
        )
        .optional()?)
}

/// `id`'s ancestors, nearest first. A link to a missing task, or a chain
/// longer than [`MAX_HOPS`] (a cycle), is an error: callers decide what a
/// node may do from this, so a broken tree must not read as a short one.
fn ancestors_in(conn: &Connection, id: &str) -> Result<Vec<TaskRecord>> {
    let Some(task) = get_task_in(conn, id)? else {
        bail!("task {id} is not in the index");
    };
    let mut chain = Vec::new();
    let mut next = task.parent_id;
    while let Some(parent_id) = next {
        if chain.len() as u32 >= MAX_HOPS {
            bail!(
                "task {} has more than {MAX_HOPS} ancestors; the tree has a cycle",
                task.slug
            );
        }
        let Some(parent) = get_task_in(conn, &parent_id)? else {
            bail!("an ancestor of task {} ({parent_id}) is gone", task.slug);
        };
        next = parent.parent_id.clone();
        chain.push(parent);
    }
    Ok(chain)
}

/// [`Database::descendants`] on `conn`.
fn descendants_in(conn: &Connection, id: &str) -> Result<Vec<(TaskRecord, u32)>> {
    let mut stmt = conn.prepare(&format!(
        "WITH RECURSIVE sub(id, depth) AS (
             SELECT id, 1 FROM tasks WHERE parent_id = ?1
             UNION
             SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id
             WHERE sub.depth <= ?2
         )
         SELECT {}, sub.depth FROM sub JOIN tasks t ON t.id = sub.id
         ORDER BY sub.depth DESC, t.slug",
        prefixed_columns("t")
    ))?;
    let rows = stmt.query_map(params![id, MAX_HOPS], |row| {
        Ok((task_from_row(row)?, row.get::<_, u32>(13)?))
    })?;
    let found: Vec<(TaskRecord, u32)> = rows.collect::<rusqlite::Result<_>>()?;
    if found.first().is_some_and(|(_, depth)| *depth > MAX_HOPS) {
        bail!("the tree under task {id} is more than {MAX_HOPS} deep; it has a cycle");
    }
    Ok(found)
}

fn child_count_in(conn: &Connection, id: &str, active_only: bool) -> Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE parent_id = ?1 AND (?2 = 0 OR state = 'active')",
        params![id, active_only],
        |row| row.get(0),
    )?;
    Ok(n as usize)
}

/// Why `id` cannot be archived: it has an active child.
fn archive_refusal_in(conn: &Connection, id: &str) -> Result<()> {
    let Some(task) = get_task_in(conn, id)? else {
        bail!("task {id} is not in the index");
    };
    let active = child_count_in(conn, id, true)?;
    if active > 0 {
        bail!(
            "{} has {active} active {} under it; archive or delete {} first",
            task.slug,
            if active == 1 { "task" } else { "tasks" },
            if active == 1 { "it" } else { "them" }
        );
    }
    Ok(())
}

/// Why `id` cannot be made active again: its parent is archived, or already
/// has `fan_out` active children besides it.
fn unarchive_refusal_in(conn: &Connection, id: &str, fan_out: Option<u32>) -> Result<()> {
    let Some(task) = get_task_in(conn, id)? else {
        bail!("task {id} is not in the index");
    };
    let issue: Option<(String, i64)> = conn
        .query_row(
            "SELECT repo_id, number FROM task_issues WHERE task_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((repo_id, number)) = issue {
        if let Some(holder) = super::issues::live_holder_in(conn, &repo_id, number as u64, id)? {
            bail!(
                "{} cannot be unarchived: task {holder} holds {}#{number}",
                task.slug,
                repo_id.strip_prefix("github.com/").unwrap_or(&repo_id)
            );
        }
    }
    let Some(parent_id) = &task.parent_id else {
        return Ok(());
    };
    let Some(parent) = get_task_in(conn, parent_id)? else {
        bail!("the parent of task {} is gone", task.slug);
    };
    if parent.state != TaskState::Active {
        bail!(
            "{} is under {}, which is archived; unarchive {} first",
            task.slug,
            parent.slug,
            parent.slug
        );
    }
    let Some(max) = fan_out else {
        return Ok(());
    };
    let active: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks
         WHERE parent_id = ?1 AND state = 'active' AND id != ?2",
        params![parent_id, id],
        |row| row.get(0),
    )?;
    if active >= i64::from(max) {
        bail!(fan_out_full(&parent.slug, active as usize, max));
    }
    Ok(())
}

/// The refusal when `parent` already has `active` children, its limit of
/// `max`.
pub fn fan_out_full(parent: &str, active: usize, max: u32) -> String {
    format!(
        "{parent} already has {active} active {} under it, its limit of {max}; \
         archive one first",
        if active == 1 { "task" } else { "tasks" }
    )
}

/// [`Database::set_run_state`] within `tx`.
fn set_run_state_in(tx: &Connection, id: &str, state: RunState, by: Option<&Setter>) -> Result<()> {
    let Some(task) = get_task_in(tx, id)? else {
        bail!("task {id} is not in the index");
    };
    let (state, by) = match (state, by) {
        (RunState::Run, None) => (state, None),
        (RunState::Run, Some(_)) => bail!("a running task has no setter"),
        (_, None) => bail!("a {} task needs a setter", state.as_str()),
        (_, Some(by)) => match &task.run_state_by {
            Some(old) if !outranks_in(tx, by, old)? => (state.max(task.run_state), Some(old)),
            _ => (state.max(task.run_state), Some(by)),
        },
    };
    if (state, by) != (task.run_state, task.run_state_by.as_ref()) {
        tx.execute(
            "UPDATE tasks SET run_state = ?2, run_state_by = ?3 WHERE id = ?1",
            params![id, state.as_str(), by.map(Setter::as_str)],
        )?;
    }
    Ok(())
}

/// [`Database::budget`] on `conn`.
fn budget_in(conn: &Connection, id: &str) -> Result<Option<BudgetRow>> {
    Ok(conn
        .query_row(
            "SELECT max_secs, max_turns, used_secs, used_turns, warned,
                    mode, grows, base_secs, base_turns, consulted, last_decision, net_reported,
                    held
             FROM task_budgets WHERE task_id = ?1",
            params![id],
            |row| {
                Ok(BudgetRow {
                    max_secs: row.get(0)?,
                    max_turns: row.get(1)?,
                    used_secs: row.get(2)?,
                    used_turns: row.get(3)?,
                    warned: row.get(4)?,
                    mode: row.get(5)?,
                    grows: row.get(6)?,
                    base_secs: row.get(7)?,
                    base_turns: row.get(8)?,
                    consulted: row.get(9)?,
                    last_decision: row.get(10)?,
                    net_reported: row.get(11)?,
                    held: row.get(12)?,
                })
            },
        )
        .optional()?)
}

/// [`Database::subtree_used`] on `conn`.
fn subtree_used_in(conn: &Connection, id: &str) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "WITH RECURSIVE sub(id, depth) AS (
             SELECT ?1, 0
             UNION
             SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id
             WHERE sub.depth < ?2
         )
         SELECT COALESCE(SUM(b.used_secs), 0), COALESCE(SUM(b.used_turns), 0)
         FROM (SELECT DISTINCT id FROM sub) s JOIN task_budgets b ON b.task_id = s.id",
        params![id, MAX_HOPS],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// How a run state's setter ranks when two hold a task at the same severity:
/// whether `new` outranks `old`. Both are the task or its ancestors, so of two
/// nodes the one nearer the root ranks higher.
fn outranks_in(conn: &Connection, new: &Setter, old: &Setter) -> Result<bool> {
    let rank = |s: &Setter| match s {
        Setter::User => 3,
        Setter::Root => 2,
        Setter::Node(_) => 1,
        Setter::Budget => 0,
    };
    match (new, old) {
        (Setter::Node(new), Setter::Node(old)) => {
            Ok(ancestors_in(conn, old)?.iter().any(|a| &a.id == new))
        }
        _ => Ok(rank(new) > rank(old)),
    }
}

/// What changed since a move was planned, in plete's words.
const MOVE_CHANGED: &str = "the tasks to move changed since plete looked; try again";

/// Why `rows` cannot be written, if it cannot: invariants 1, 2, 4, 6, 8 and
/// 10 of a move, read on `conn`. The movers are tasks under the assistant
/// and, with `deleting`, all of that task's children, else still under the
/// parent they were planned under; `to` is active and takes tasks, and has
/// room for the active movers (archived ones do not count); no node's run
/// state would change; and the subtrees, their stored grants and the setters
/// to rewrite are as planned. Without `deleting`, `to` is no mover or below
/// one (no cycle) and nothing ends up deeper than `max_depth`. A `--reparent`
/// moves to the grandparent, so it makes no cycle and nothing deeper (the
/// same checks hold, and pass); no budget fuller is checked.
fn move_refusal_in(conn: &Connection, rows: &MoveRows) -> Result<Option<String>> {
    let Some(to) = get_task_in(conn, &rows.to)? else {
        return Ok(Some(MOVE_CHANGED.into()));
    };
    if to.state != TaskState::Active {
        return Ok(Some(format!("{} is archived; it takes no tasks", to.slug)));
    }
    let takes = match to.kind {
        TaskKind::Assistant => true,
        TaskKind::Work => to.parent_id.is_some(),
        TaskKind::Setup => false,
    };
    if !takes {
        return Ok(Some(format!(
            "{} is not under the assistant; only the assistant and the tasks under it have \
             tasks under them",
            to.slug
        )));
    }
    let mut chain = vec![to.clone()];
    chain.extend(ancestors_in(conn, &to.id)?);

    let mut movers = Vec::new();
    for id in &rows.movers {
        let Some(mover) = get_task_in(conn, id)? else {
            return Ok(Some(MOVE_CHANGED.into()));
        };
        if mover.kind == TaskKind::Assistant {
            return Ok(Some("the assistant is the root; it is never moved".into()));
        }
        if mover.parent_id.is_none() {
            return Ok(Some(format!(
                "task {} has no parent; only a task under the assistant is moved",
                mover.slug
            )));
        }
        if rows.deleting.is_none() {
            if chain.iter().any(|t| t.id == mover.id) {
                return Ok(Some(format!(
                    "{} is {} or below it; a task cannot move under itself",
                    to.slug, mover.slug
                )));
            }
            if mover.parent_id != rows.from {
                return Ok(Some(MOVE_CHANGED.into()));
            }
        }
        movers.push(mover);
    }
    // A delete's move only shortens the tree: a tree deeper than a lowered
    // limit can still be reparented.
    if let Some(deepest) = rows.max_depth.filter(|_| rows.deleting.is_none()) {
        let at = chain.len() as u32;
        for mover in &movers {
            let height = descendants_in(conn, &mover.id)?
                .into_iter()
                .map(|(_, depth)| depth)
                .max()
                .unwrap_or(0);
            if at + height > deepest {
                return Ok(Some(format!(
                    "task {} would sit {} levels below the assistant, under task {}; \
                     `[tasks] max_depth` is {deepest}",
                    mover.slug,
                    at + height,
                    to.slug
                )));
            }
        }
    }
    if let Some(deleting) = &rows.deleting {
        let Some(task) = get_task_in(conn, deleting)? else {
            return Ok(Some(MOVE_CHANGED.into()));
        };
        let mut children: Vec<String> = conn
            .prepare("SELECT id FROM tasks WHERE parent_id = ?1")?
            .query_map(params![deleting], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        children.sort();
        let mut planned = rows.movers.clone();
        planned.sort();
        if task.parent_id.as_deref() != Some(to.id.as_str()) || children != planned {
            return Ok(Some(MOVE_CHANGED.into()));
        }
    }

    if let Some(max) = rows.fan_out {
        let staying = conn
            .prepare("SELECT id FROM tasks WHERE parent_id = ?1 AND state = 'active'")?
            .query_map(params![to.id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|id| Some(id) != rows.deleting.as_ref() && !rows.movers.contains(id))
            .count();
        let coming = movers
            .iter()
            .filter(|m| m.state == TaskState::Active)
            .count();
        if staying + coming > max as usize {
            return Ok(Some(format!(
                "{} may have {max} active {} under it; it has {staying}, and {coming} would \
                 move in",
                to.slug,
                if max == 1 { "task" } else { "tasks" }
            )));
        }
    }

    let mut subtree = Vec::new();
    for mover in &movers {
        subtree.push(mover.clone());
        subtree.extend(descendants_in(conn, &mover.id)?.into_iter().map(|(t, _)| t));
    }
    let ids: Vec<&str> = subtree.iter().map(|t| t.id.as_str()).collect();
    let planned: Vec<&str> = rows.grants.iter().map(|(id, _, _)| id.as_str()).collect();
    let (mut a, mut b) = (ids.clone(), planned);
    a.sort();
    b.sort();
    if a != b {
        return Ok(Some(MOVE_CHANGED.into()));
    }
    // What the new chain of managers lets through, as they hold it now: a
    // grant narrowed meanwhile must not leave a node with more than its new
    // parent has (C14). The assistant's list is config, fixed while plete runs.
    let mut through: Option<Vec<String>> = None;
    for t in chain.iter().filter(|t| t.kind != TaskKind::Assistant) {
        let held: Vec<String> = conn
            .prepare("SELECT capability FROM task_grants WHERE task_id = ?1")?
            .query_map(params![t.id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        through = Some(match through {
            Some(mut list) => {
                list.retain(|c| held.contains(c));
                list
            }
            None => held,
        });
    }
    if let Some(through) = &through {
        if rows
            .grants
            .iter()
            .any(|(_, _, kept)| kept.iter().any(|c| !through.contains(c)))
        {
            return Ok(Some(MOVE_CHANGED.into()));
        }
    }
    for (id, stored, _) in &rows.grants {
        let now: Vec<String> = conn
            .prepare("SELECT capability FROM task_grants WHERE task_id = ?1 ORDER BY capability")?
            .query_map(params![id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if &now != stored {
            return Ok(Some(MOVE_CHANGED.into()));
        }
    }

    let above = chain
        .iter()
        .map(|t| t.run_state)
        .max()
        .unwrap_or(RunState::Run);
    for node in &subtree {
        let old = ancestors_in(conn, &node.id)?;
        // Its ancestors in the subtree come first; the rest change.
        let inside = old.iter().take_while(|a| ids.contains(&a.id.as_str()));
        let after = inside
            .map(|a| a.run_state)
            .chain([node.run_state, above])
            .max()
            .unwrap_or(RunState::Run);
        let before = old
            .iter()
            .map(|a| a.run_state)
            .chain([node.run_state])
            .max()
            .unwrap_or(RunState::Run);
        if before != after {
            return Ok(Some(format!(
                "task {} is {} where it is, and would be {} under {}; pause or resume first",
                node.slug,
                run_word(before),
                run_word(after),
                to.slug
            )));
        }
        let planned = rows.setters.iter().find(|(id, _, _)| id == &node.id);
        let off_chain = match &node.run_state_by {
            Some(Setter::Node(x)) => {
                !ids.contains(&x.as_str()) && !chain.iter().any(|t| &t.id == x)
            }
            _ => false,
        };
        match (planned, off_chain) {
            (Some((_, old, _)), true) if node.run_state_by.as_ref() == Some(old) => {}
            (None, false) => {}
            _ => return Ok(Some(MOVE_CHANGED.into())),
        }
    }
    Ok(None)
}

/// A run state as a refusal says it.
fn run_word(state: RunState) -> &'static str {
    match state {
        RunState::Run => "running",
        RunState::Paused => "paused",
        RunState::Stopped => "stopped",
    }
}

impl Database {
    pub fn insert_task(&self, task: &TaskRecord) -> Result<()> {
        insert_task_in(&self.conn(), task)
    }

    pub fn get_task(&self, id: &str) -> Result<Option<TaskRecord>> {
        get_task_in(&self.conn(), id)
    }

    pub fn get_task_by_slug(&self, slug: &str) -> Result<Option<TaskRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE slug = ?1"),
                params![slug],
                task_from_row,
            )
            .optional()?)
    }

    /// Tasks in `state` (all of them for `None`), most recently active first.
    /// The assistant is not among them: it is no task to list, open, archive
    /// or delete.
    pub fn list_tasks(&self, state: Option<TaskState>) -> Result<Vec<TaskRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE (?1 IS NULL OR state = ?1) AND kind NOT IN ('assistant', 'setup')
             ORDER BY last_activity DESC, created_at DESC, slug"
        ))?;
        let rows = stmt.query_map(params![state.map(TaskState::as_str)], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The assistant's row, once it has one.
    pub fn get_assistant_task(&self) -> Result<Option<TaskRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE kind = 'assistant'"),
                [],
                task_from_row,
            )
            .optional()?)
    }

    /// Set a task's own PR policy (`plete task new --pr`).
    pub fn set_task_pr(&self, id: &str, pr: Option<PrMode>) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET pr = ?2 WHERE id = ?1",
            params![id, pr.map(PrMode::as_str)],
        )?;
        Ok(())
    }

    /// Record the agent profile task `id` is started as.
    pub fn set_task_agent(&self, id: &str, agent: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_agents (task_id, agent) VALUES (?1, ?2)
             ON CONFLICT(task_id) DO UPDATE SET agent = excluded.agent",
            params![id, agent],
        )?;
        Ok(())
    }

    /// The agent profile task `id` is started as, if it was given one.
    pub fn task_agent(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT agent FROM task_agents WHERE task_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Make session `session_id`, run in `dir`, what task `id`'s first
    /// start forks.
    pub fn set_task_fork_base(&self, id: &str, session_id: &str, dir: &Path) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_fork_base (task_id, session_id, dir) VALUES (?1, ?2, ?3)
             ON CONFLICT(task_id) DO UPDATE SET session_id = excluded.session_id,
                                                dir = excluded.dir",
            params![id, session_id, dir.to_string_lossy()],
        )?;
        Ok(())
    }

    /// The session task `id`'s first start forks, and where it ran, if it
    /// was given one.
    pub fn task_fork_base(&self, id: &str) -> Result<Option<(String, PathBuf)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT session_id, dir FROM task_fork_base WHERE task_id = ?1",
                params![id],
                |row| Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?))),
            )
            .optional()?)
    }

    /// Hold task `id`'s start for the warm-up of `profile` for `scope`, built
    /// by process `pid`.
    pub fn hold_warmup(
        &self,
        id: &str,
        profile: &str,
        scope: &str,
        pid: i64,
        due_at: i64,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_warmup (task_id, profile, scope, build_pid, due_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(task_id) DO UPDATE SET profile = excluded.profile,
                 scope = excluded.scope, build_pid = excluded.build_pid, note = NULL,
                 due_at = excluded.due_at",
            params![id, profile, scope, pid, due_at],
        )?;
        Ok(())
    }

    /// The tasks held on build `old` of `profile` for `scope` wait on `new`:
    /// the build was replaced.
    pub fn repoint_warmup(&self, profile: &str, scope: &str, old: i64, new: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE task_warmup SET build_pid = ?4
             WHERE profile = ?1 AND scope = ?2 AND build_pid = ?3",
            params![profile, scope, old, new],
        )?;
        Ok(())
    }

    /// Record that task `id` starts cold, without a hold: `note` says why.
    pub fn note_warmup(&self, id: &str, profile: &str, scope: &str, note: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_warmup (task_id, profile, scope, build_pid, note)
             VALUES (?1, ?2, ?3, NULL, ?4)
             ON CONFLICT(task_id) DO UPDATE SET build_pid = NULL, note = excluded.note",
            params![id, profile, scope, note],
        )?;
        Ok(())
    }

    /// The process building the warm-up of `profile` for `scope`, if a task
    /// waits on one.
    pub fn warmup_build_pid(&self, profile: &str, scope: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT build_pid FROM task_warmup
                 WHERE profile = ?1 AND scope = ?2 AND build_pid IS NOT NULL",
                params![profile, scope],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Every build a task waits on: profile, scope, pid and the earliest
    /// time a task held on it is given up on.
    pub fn warmup_builds(&self) -> Result<Vec<(String, String, i64, i64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT profile, scope, build_pid, MIN(due_at) FROM task_warmup
             WHERE build_pid IS NOT NULL GROUP BY profile, scope, build_pid
             ORDER BY profile, scope",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The tasks held for the warm-up of `profile` for `scope`, oldest first;
    /// only those on build `pid`, and past their deadline at `overdue_at`,
    /// if given.
    pub fn warmup_waiters(
        &self,
        profile: &str,
        scope: &str,
        pid: Option<i64>,
        overdue_at: Option<i64>,
    ) -> Result<Vec<TaskRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM task_warmup w JOIN tasks t ON t.id = w.task_id
             WHERE w.profile = ?1 AND w.scope = ?2 AND w.build_pid IS NOT NULL
               AND (?3 IS NULL OR w.build_pid = ?3)
               AND (?4 IS NULL OR w.due_at < ?4)
             ORDER BY t.created_at, w.rowid",
            prefixed_columns("t")
        ))?;
        let rows = stmt.query_map(params![profile, scope, pid, overdue_at], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Let task `id` go: its hold ends, and `note` says why it starts cold,
    /// if it does. True for the one call that ended it, so two that race
    /// (the build and a reaper) start the task once.
    pub fn release_warmup(&self, id: &str, note: Option<&str>) -> Result<bool> {
        let released = self.conn().execute(
            "UPDATE task_warmup SET build_pid = NULL, note = ?2
             WHERE task_id = ?1 AND build_pid IS NOT NULL",
            params![id, note],
        )?;
        Ok(released == 1)
    }

    /// Whether task `id`'s start is held for a warm-up.
    pub fn warming_up(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM task_warmup WHERE task_id = ?1 AND build_pid IS NOT NULL",
                params![id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The tasks held for a warm-up.
    pub fn warming_up_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT task_id FROM task_warmup WHERE build_pid IS NOT NULL")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Why task `id` started cold, if its warm-up did not give it a fork.
    pub fn warmup_note(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT note FROM task_warmup WHERE task_id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// A task's own PR policy, if it was given one.
    pub fn task_pr(&self, id: &str) -> Result<Option<PrMode>> {
        let pr: Option<Option<String>> = self
            .conn()
            .query_row("SELECT pr FROM tasks WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(pr.flatten().as_deref().and_then(PrMode::parse))
    }

    /// The setup agent's row, once it has one.
    pub fn get_setup_task(&self) -> Result<Option<TaskRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE kind = 'setup'"),
                [],
                task_from_row,
            )
            .optional()?)
    }

    /// Record who started a task: [`STARTED_BY_USER`], or the id of the
    /// task that made it.
    pub fn set_task_started_by(&self, id: &str, by: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET started_by = ?2 WHERE id = ?1",
            params![id, by],
        )?;
        Ok(())
    }

    /// Set the project a task is made from, or `None` for no project
    /// (`plete task project`).
    pub fn set_task_project(&self, id: &str, project: Option<&str>) -> Result<()> {
        let changed = self.conn().execute(
            "UPDATE tasks SET project = ?2 WHERE id = ?1",
            params![id, project],
        )?;
        if changed == 0 {
            bail!("there is no task {id}");
        }
        Ok(())
    }

    /// Make a task quiet, or not (`plete task quiet`): notify off, or not
    /// decided.
    pub fn set_task_quiet(&self, id: &str, quiet: bool) -> Result<()> {
        let notify = quiet.then_some(false);
        let changed = self.conn().execute(
            "UPDATE tasks SET quiet = ?2, notify = ?3 WHERE id = ?1",
            params![id, quiet, notify],
        )?;
        if changed == 0 {
            bail!("there is no task {id}");
        }
        Ok(())
    }

    /// Set whether a task's events tell the user, or `None` to leave it to
    /// who started it (`plete task notify`).
    pub fn set_task_notify(&self, id: &str, notify: Option<bool>) -> Result<()> {
        let changed = self.conn().execute(
            "UPDATE tasks SET notify = ?2 WHERE id = ?1",
            params![id, notify],
        )?;
        if changed == 0 {
            bail!("there is no task {id}");
        }
        Ok(())
    }

    /// Turn notify on for a task that has none set, as the user's first
    /// input does; true if it changed.
    pub fn default_task_notify_on(&self, id: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE tasks SET notify = 1 WHERE id = ?1 AND notify IS NULL AND quiet = 0",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// Who started a task and whether it is quiet; the defaults for one
    /// that is gone.
    pub fn task_notify_flags(&self, id: &str) -> Result<NotifyFlags> {
        Ok(self
            .conn()
            .query_row(
                "SELECT started_by, quiet, notify FROM tasks WHERE id = ?1",
                params![id],
                |row| {
                    Ok(NotifyFlags {
                        started_by: row.get(0)?,
                        quiet: row.get(1)?,
                        notify: row.get(2)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Claim blocked report `id` to be told of as stuck: true only the
    /// first time, so of two sweeps at once one tells.
    pub fn claim_stuck(&self, id: i64) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE task_reports SET stuck_told = 1 WHERE id = ?1 AND stuck_told = 0",
            params![id],
        )?;
        Ok(changed == 1)
    }

    /// Claim open ask `id` to be re-posted to `holder`: true only the
    /// first time, and only while it is open, `holder` holds it and the
    /// user does not.
    pub fn claim_reask(&self, id: i64, holder: &str) -> Result<bool> {
        let changed = self.conn().execute(
            &format!(
                "UPDATE task_reports AS r SET reasked = 1 WHERE r.id = ?1 AND r.reasked = 0 \
                 AND r.to_id = ?2 AND r.needs_user = 0 AND {OPEN_ASK}"
            ),
            params![id, holder],
        )?;
        Ok(changed == 1)
    }

    /// Undo [`Self::claim_reask`], for a re-post that did not get through:
    /// the next sweep tries again.
    pub fn release_reask(&self, id: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE task_reports SET reasked = 0 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Claim open ask `id` to tell the user it is unanswered: true only the
    /// first time, and only while it is open.
    pub fn claim_unanswered(&self, id: i64) -> Result<bool> {
        let changed = self.conn().execute(
            &format!(
                "UPDATE task_reports AS r SET unanswered_told = 1 \
                 WHERE r.id = ?1 AND r.unanswered_told = 0 AND {OPEN_ASK}"
            ),
            params![id],
        )?;
        Ok(changed == 1)
    }

    pub fn set_task_state(&self, id: &str, state: TaskState) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET state = ?2 WHERE id = ?1",
            params![id, state.as_str()],
        )?;
        Ok(())
    }

    /// Move a task's last activity forward to `at`; never back, so a late
    /// report of something older cannot reorder the list.
    pub fn touch_task(&self, id: &str, at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
            params![id, at],
        )?;
        Ok(())
    }

    /// Remove a task's rows: its worktrees, sessions and PR history go with
    /// it, and what it used goes to its parent ([`keep_spend_in`]). The
    /// caller deals with what is on disk.
    pub fn delete_task(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        delete_task_in(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Record a worktree added to a task, returning its row id.
    pub fn insert_task_worktree(&self, wt: &TaskWorktreeRecord) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO task_worktrees (task_id, repo_id, dir_name, branch, created_branch,
                                         head_oid, stash_ref, pr_number, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                wt.task_id,
                wt.repo_id,
                wt.dir_name,
                wt.branch,
                i32::from(wt.created_branch),
                wt.head_oid,
                wt.stash_ref,
                wt.pr_number.map(|n| n as i64),
                wt.created_at,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Rewrite a worktree row's mutable fields (branch, archive state, PR),
    /// keyed by its id.
    pub fn update_task_worktree(&self, wt: &TaskWorktreeRecord) -> Result<()> {
        self.conn().execute(
            "UPDATE task_worktrees
             SET branch = ?2, created_branch = ?3, head_oid = ?4, stash_ref = ?5, pr_number = ?6
             WHERE id = ?1",
            params![
                wt.id,
                wt.branch,
                i32::from(wt.created_branch),
                wt.head_oid,
                wt.stash_ref,
                wt.pr_number.map(|n| n as i64),
            ],
        )?;
        Ok(())
    }

    pub fn list_task_worktrees(&self, task_id: &str) -> Result<Vec<TaskWorktreeRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_WORKTREE_COLUMNS} FROM task_worktrees
             WHERE task_id = ?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map(params![task_id], task_worktree_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get_task_worktree(
        &self,
        task_id: &str,
        dir_name: &str,
    ) -> Result<Option<TaskWorktreeRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {TASK_WORKTREE_COLUMNS} FROM task_worktrees
                     WHERE task_id = ?1 AND dir_name = ?2"
                ),
                params![task_id, dir_name],
                task_worktree_from_row,
            )
            .optional()?)
    }

    /// Every task worktree of `repo_id` on `branch`: who holds a branch, for
    /// refusing to check it out twice.
    pub fn task_worktrees_on_branch(
        &self,
        repo_id: &str,
        branch: &str,
    ) -> Result<Vec<TaskWorktreeRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_WORKTREE_COLUMNS} FROM task_worktrees
             WHERE repo_id = ?1 AND branch = ?2 ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![repo_id, branch], task_worktree_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every task worktree of `repo_id`, in any task.
    pub fn task_worktrees_of_repo(&self, repo_id: &str) -> Result<Vec<TaskWorktreeRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_WORKTREE_COLUMNS} FROM task_worktrees
             WHERE repo_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![repo_id], task_worktree_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_task_worktree(&self, task_id: &str, dir_name: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM task_worktrees WHERE task_id = ?1 AND dir_name = ?2",
            params![task_id, dir_name],
        )?;
        Ok(())
    }

    /// Insert a session, or refresh its name and activity if it is known.
    /// The parent and creation time are fixed by whoever saw it first.
    pub fn upsert_task_session(&self, s: &TaskSessionRecord) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_sessions (session_id, task_id, parent_id, name, created_at, last_activity)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session_id) DO UPDATE SET
               name = excluded.name,
               last_activity = MAX(last_activity, excluded.last_activity)",
            params![
                s.session_id,
                s.task_id,
                s.parent_id,
                s.name,
                s.created_at,
                s.last_activity,
            ],
        )?;
        Ok(())
    }

    /// A task's sessions, most recently active first.
    pub fn list_task_sessions(&self, task_id: &str) -> Result<Vec<TaskSessionRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT session_id, task_id, parent_id, name, created_at, last_activity
             FROM task_sessions WHERE task_id = ?1
             ORDER BY last_activity DESC, created_at DESC",
        )?;
        let rows = stmt.query_map(params![task_id], task_session_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A task's wake interval in seconds and when it was last woken, in unix
    /// seconds: none for a task never set to be woken.
    pub fn wake(&self, task_id: &str) -> Result<(Option<i64>, Option<i64>)> {
        Ok(self
            .conn()
            .query_row(
                "SELECT wake_secs, last_wake_at FROM tasks WHERE id = ?1",
                params![task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, None)))
    }

    /// Set how often the task's agent is woken (none: never).
    pub fn set_wake(&self, task_id: &str, secs: Option<i64>) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET wake_secs = ?2 WHERE id = ?1",
            params![task_id, secs],
        )?;
        Ok(())
    }

    /// Note that the task's agent was woken at `at`.
    pub fn touch_wake(&self, task_id: &str, at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET last_wake_at = ?2 WHERE id = ?1",
            params![task_id, at],
        )?;
        Ok(())
    }

    /// Count a turn ended in session `session_id`.
    pub fn add_session_turn(&self, session_id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE task_sessions SET turns = turns + 1 WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    /// The turns session `session_id` has ended, and when it was made.
    pub fn session_age(&self, session_id: &str) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT turns, created_at FROM task_sessions WHERE session_id = ?1",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Give a session a new display name.
    pub fn rename_task_session(&self, session_id: &str, name: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE task_sessions SET name = ?2 WHERE session_id = ?1",
            params![session_id, name],
        )?;
        Ok(())
    }

    /// Mark `session_id` as the task's primary session, unmarking any other;
    /// `None` leaves it with none.
    pub fn set_primary_session(&self, task_id: &str, session_id: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE task_sessions SET is_primary = (session_id IS ?2) WHERE task_id = ?1",
            params![task_id, session_id],
        )?;
        Ok(())
    }

    /// The session marked primary, if any.
    pub fn primary_session(&self, task_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT session_id FROM task_sessions WHERE task_id = ?1 AND is_primary != 0
                 LIMIT 1",
                params![task_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Make `session_id` the task's one session, the one it resumes.
    pub fn set_task_session(&self, task_id: &str, session_id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE tasks SET session_id = ?2 WHERE id = ?1",
            params![task_id, session_id],
        )?;
        Ok(())
    }

    /// The task's one session, if one has been set.
    pub fn task_session(&self, task_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT session_id FROM tasks WHERE id = ?1",
                params![task_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Forget a session.
    pub fn delete_task_session(&self, session_id: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM task_sessions WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    pub fn touch_task_session(&self, session_id: &str, at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE task_sessions SET last_activity = MAX(last_activity, ?2) WHERE session_id = ?1",
            params![session_id, at],
        )?;
        Ok(())
    }

    /// Record what GitHub last said about a PR the task opened or reviewed.
    pub fn upsert_task_pr(&self, pr: &TaskPrRecord) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_prs (task_id, repo_id, number, title, url, state, is_draft,
                                   additions, deletions, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(task_id, repo_id, number) DO UPDATE SET
               title = excluded.title,
               url = excluded.url,
               state = excluded.state,
               is_draft = excluded.is_draft,
               additions = excluded.additions,
               deletions = excluded.deletions,
               updated_at = excluded.updated_at",
            params![
                pr.task_id,
                pr.repo_id,
                pr.number as i64,
                pr.title,
                pr.url,
                pr.state,
                i32::from(pr.is_draft),
                pr.additions as i64,
                pr.deletions as i64,
                pr.updated_at,
            ],
        )?;
        Ok(())
    }

    /// The tasks whose history records PR `number` of `repo_id`.
    pub fn tasks_with_pr(&self, repo_id: &str, number: u64) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT task_id FROM task_prs WHERE repo_id = ?1 AND number = ?2 ORDER BY task_id",
        )?;
        let rows = stmt.query_map(params![repo_id, number as i64], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A task's PR history, most recently updated first.
    pub fn list_task_prs(&self, task_id: &str) -> Result<Vec<TaskPrRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT task_id, repo_id, number, title, url, state, is_draft, additions, deletions,
                    updated_at
             FROM task_prs WHERE task_id = ?1
             ORDER BY updated_at DESC, number DESC",
        )?;
        let rows = stmt.query_map(params![task_id], task_pr_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record a report, returning its id.
    pub fn insert_report(
        &self,
        task_id: &str,
        to_id: &str,
        kind: ReportKind,
        body: &str,
        at: i64,
    ) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO task_reports (task_id, to_id, kind, body, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task_id, to_id, kind.as_str(), body, at],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Record a `status` report about `task_id`, unless its last one that
    /// starts with `word` was sent at or after `since`: the same event told
    /// already, whatever other events were told since (a `budget` report
    /// between two sweeps of one idle spell does not make it news again).
    /// Checked and written in one write transaction, so two processes
    /// telling the same event record it once. Returns the new report's id,
    /// or None when it was told already.
    pub fn insert_status_report_unless_told(
        &self,
        task_id: &str,
        to_id: &str,
        word: &str,
        body: &str,
        since: i64,
        at: i64,
    ) -> Result<Option<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last = tx
            .query_row(
                &format!(
                    "SELECT {TASK_REPORT_COLUMNS} FROM task_reports
                     WHERE task_id = ?1 AND kind = 'status'
                       AND substr(body, 1, length(?2)) = ?2
                     ORDER BY id DESC LIMIT 1"
                ),
                params![task_id, word],
                task_report_from_row,
            )
            .optional()?;
        if last.is_some_and(|r| r.at >= since) {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO task_reports (task_id, to_id, kind, body, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task_id, to_id, ReportKind::Status.as_str(), body, at],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Some(id))
    }

    /// The latest report about a task matching `filter`, a condition on
    /// `kind`. By id, not `at`: two in the same second keep their order.
    fn last_report_where(&self, task_id: &str, filter: &str) -> Result<Option<TaskReportRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {TASK_REPORT_COLUMNS} FROM task_reports
                     WHERE task_id = ?1 AND {filter} ORDER BY id DESC LIMIT 1"
                ),
                params![task_id],
                task_report_from_row,
            )
            .optional()?)
    }

    /// The latest report about a task, of any kind.
    pub fn last_report(&self, task_id: &str) -> Result<Option<TaskReportRecord>> {
        self.last_report_where(task_id, "1")
    }

    /// The latest report plete sent about a task on its own.
    pub fn last_status_report(&self, task_id: &str) -> Result<Option<TaskReportRecord>> {
        self.last_report_where(task_id, "kind = 'status'")
    }

    /// The latest report the task sent itself.
    pub fn last_own_report(&self, task_id: &str) -> Result<Option<TaskReportRecord>> {
        self.last_report_where(task_id, "kind <> 'status'")
    }

    /// The task's latest report that closes an ask filed before it
    /// ([`CLOSES_ASK`]): its open ask, if any, is this one.
    pub fn last_closing_report(&self, task_id: &str) -> Result<Option<TaskReportRecord>> {
        self.last_report_where(task_id, CLOSES_ASK)
    }

    /// The reports about `id` itself, of any kind, newest first, at most
    /// `limit`.
    pub fn reports_about(&self, id: &str, limit: u32) -> Result<Vec<TaskReportRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_REPORT_COLUMNS} FROM task_reports
             WHERE task_id = ?1 ORDER BY id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![id, limit], task_report_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The reports about `id` and those sent to it, newest first, at most
    /// `limit`.
    pub fn reports_for(&self, id: &str, limit: u32) -> Result<Vec<TaskReportRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_REPORT_COLUMNS} FROM task_reports
             WHERE task_id = ?1 OR to_id = ?1 ORDER BY id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![id, limit], task_report_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get_report(&self, id: i64) -> Result<Option<TaskReportRecord>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {TASK_REPORT_COLUMNS} FROM task_reports WHERE id = ?1"),
                params![id],
                task_report_from_row,
            )
            .optional()?)
    }

    /// The open asks ([`OPEN_ASK`]) held by `holder`, or every one with
    /// None, oldest first.
    pub fn open_asks(&self, holder: Option<&str>) -> Result<Vec<TaskReportRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM task_reports r
             WHERE {OPEN_ASK} AND (?1 IS NULL OR r.to_id = ?1) ORDER BY r.id",
            prefixed(TASK_REPORT_COLUMNS, "r")
        ))?;
        let rows = stmt.query_map(params![holder], task_report_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Pass ask `id`, held by `holder`, to `to`, or keep it at `holder`
    /// (`to` is `holder`) marked for the user with `needs_user`. Refused
    /// unless it is open, `holder` holds it and the user does not have it
    /// already: checked and written in one write transaction, so of two
    /// escalations, or an escalation and an answer, one wins. Returns the
    /// row as written.
    pub fn escalate_report(
        &self,
        id: i64,
        holder: &str,
        to: &str,
        needs_user: bool,
    ) -> Result<TaskReportRecord> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            &format!(
                "UPDATE task_reports AS r SET to_id = ?2, needs_user = ?3
                 WHERE r.id = ?1 AND r.to_id = ?4 AND r.needs_user = 0 AND {OPEN_ASK}"
            ),
            params![id, to, needs_user, holder],
        )?;
        let row = changed_report_in(&tx, id, changed)?;
        tx.commit()?;
        Ok(row)
    }

    /// Answer ask `id` with `answer`, by `by` (a task id, or `user`).
    /// Refused unless it is open and, with `holder`, held by it and not
    /// passed to the user; with None (the user), whoever holds it. Checked
    /// and written in one write transaction. Returns the row as written.
    pub fn answer_report(
        &self,
        id: i64,
        holder: Option<&str>,
        answer: &str,
        by: &str,
    ) -> Result<TaskReportRecord> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            &format!(
                "UPDATE task_reports AS r SET answer = ?2, answered_by = ?3
                 WHERE r.id = ?1 AND {OPEN_ASK}
                   AND (?4 IS NULL OR (r.to_id = ?4 AND r.needs_user = 0))"
            ),
            params![id, answer, by, holder],
        )?;
        let row = changed_report_in(&tx, id, changed)?;
        tx.commit()?;
        Ok(row)
    }

    pub fn insert_brief(&self, brief: &TaskBriefRecord) -> Result<()> {
        insert_brief_in(&self.conn(), brief)
    }

    pub fn get_brief(&self, task_id: &str) -> Result<Option<TaskBriefRecord>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT task_id, goal, done_when, created_by FROM task_briefs WHERE task_id = ?1",
                params![task_id],
                |row| {
                    Ok(TaskBriefRecord {
                        task_id: row.get(0)?,
                        goal: row.get(1)?,
                        done_when: row.get(2)?,
                        created_by: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// `id`'s children in any state, oldest first.
    pub fn children(&self, id: &str) -> Result<Vec<TaskRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE parent_id = ?1 ORDER BY created_at, slug"
        ))?;
        let rows = stmt.query_map(params![id], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn child_count(&self, id: &str, active_only: bool) -> Result<usize> {
        child_count_in(&self.conn(), id, active_only)
    }

    /// Everything below `id`, with its depth under it (a child is 1), deepest
    /// first and then by slug: the order to work a subtree leaves first. A
    /// subtree deeper than [`MAX_HOPS`] (a cycle) is an error.
    pub fn descendants(&self, id: &str) -> Result<Vec<(TaskRecord, u32)>> {
        descendants_in(&self.conn(), id)
    }

    /// `id`'s ancestors, nearest first; see [`ancestors_in`].
    pub fn ancestors(&self, id: &str) -> Result<Vec<TaskRecord>> {
        ancestors_in(&self.conn(), id)
    }

    /// How many ancestors `id` has: 0 for the assistant and for a top-level
    /// task.
    pub fn depth(&self, id: &str) -> Result<u32> {
        Ok(self.ancestors(id)?.len() as u32)
    }

    /// Whether `id` is below `of`; never for `of` itself.
    pub fn is_strict_descendant(&self, id: &str, of: &str) -> Result<bool> {
        Ok(self.ancestors(id)?.iter().any(|a| a.id == of))
    }

    /// The capabilities granted to `id` itself, sorted; what it may use is
    /// this narrowed by its ancestors'.
    pub fn grants(&self, id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT capability FROM task_grants WHERE task_id = ?1 ORDER BY capability")?;
        let rows = stmt.query_map(params![id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace `id`'s grant with `caps`.
    pub fn set_grants(&self, id: &str, caps: &[&str]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM task_grants WHERE task_id = ?1", params![id])?;
        insert_grants_in(&tx, id, caps)?;
        tx.commit()?;
        Ok(())
    }

    /// Record a child of `rec.parent_id` with its grant, budget (max seconds,
    /// max turns) and brief, all or nothing. The parent is read again under
    /// the write lock, so a child is never made under a parent archived since
    /// the caller looked, nor past `fan_out` active children by two makers at
    /// once.
    pub fn insert_child(
        &self,
        rec: &TaskRecord,
        grants: &[&str],
        budget: Option<(Option<i64>, Option<i64>)>,
        mode: Option<&str>,
        brief: Option<&TaskBriefRecord>,
        fan_out: Option<u32>,
    ) -> Result<()> {
        let Some(parent_id) = &rec.parent_id else {
            bail!("task {} has no parent to be made under", rec.slug);
        };
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(parent) = get_task_in(&tx, parent_id)? else {
            bail!("the parent of task {} is gone", rec.slug);
        };
        if parent.state != TaskState::Active {
            bail!("{} is archived; it takes no new tasks", parent.slug);
        }
        if let Some(max) = fan_out {
            let active = child_count_in(&tx, parent_id, true)?;
            if active >= max as usize {
                bail!(fan_out_full(&parent.slug, active, max));
            }
        }
        insert_task_in(&tx, rec)?;
        insert_grants_in(&tx, &rec.id, grants)?;
        if budget.is_some() || mode.is_some() {
            let (max_secs, max_turns) = budget.unwrap_or_default();
            tx.execute(
                "INSERT INTO task_budgets (task_id, max_secs, max_turns, base_secs, base_turns, mode)
                 VALUES (?1, ?2, ?3, ?2, ?3, ?4)",
                params![rec.id, max_secs, max_turns, mode],
            )?;
        }
        if let Some(brief) = brief {
            insert_brief_in(&tx, brief)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Why `id` cannot be archived now, if it cannot: it has an active
    /// child. [`Database::archive_task`] checks again as it writes; this is
    /// for refusing before any work.
    pub fn check_archive(&self, id: &str) -> Result<()> {
        archive_refusal_in(&self.conn(), id)
    }

    /// Archive `id`'s row, unless it has an active child: checked and written
    /// under one write lock, so no child slips in between.
    pub fn archive_task(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        archive_refusal_in(&tx, id)?;
        tx.execute(
            "UPDATE tasks SET state = 'archived' WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Why `id` cannot be made active again now, if it cannot: its parent is
    /// archived, or already has `fan_out` active children.
    /// [`Database::unarchive_task`] checks again as it writes; this is for
    /// refusing before any work.
    pub fn check_unarchive(&self, id: &str, fan_out: Option<u32>) -> Result<()> {
        unarchive_refusal_in(&self.conn(), id, fan_out)
    }

    /// Make `id`'s row active again, unless its parent is archived or already
    /// has `fan_out` active children; checked and written under one write
    /// lock.
    pub fn unarchive_task(&self, id: &str, fan_out: Option<u32>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        unarchive_refusal_in(&tx, id, fan_out)?;
        tx.execute(
            "UPDATE tasks SET state = 'active' WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// `id`'s own budget row, if it has a limit or has used anything.
    pub fn budget(&self, id: &str) -> Result<Option<BudgetRow>> {
        budget_in(&self.conn(), id)
    }

    /// Set `id`'s limits, keeping what it has used. The thresholds are told
    /// again against the new limits, and the limits become the base that
    /// auto growth is bounded by: a human decision restarts it.
    pub fn set_budget_max(&self, id: &str, secs: Option<i64>, turns: Option<i64>) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_budgets (task_id, max_secs, max_turns, base_secs, base_turns)
             VALUES (?1, ?2, ?3, ?2, ?3)
             ON CONFLICT(task_id) DO UPDATE SET
               max_secs = excluded.max_secs,
               max_turns = excluded.max_turns,
               base_secs = excluded.max_secs,
               base_turns = excluded.max_turns,
               grows = 0,
               warned = 0,
               consulted = 0,
               net_reported = 0,
               held = 0",
            params![id, secs, turns],
        )?;
        Ok(())
    }

    /// Set `id`'s own budget mode override; `None` clears it, so the task
    /// inherits. A task with no budget row gets one with no limits. What was
    /// told is left as it is: see [`Database::restart_told`].
    ///
    /// A change that takes the task, and so the rows that inherit it, away
    /// from `auto` also drops what a classifier was asked (`consulted`) in
    /// them, so an answer for `auto`, still on its way, is stale when it
    /// lands. Away is judged on the mode in force (the nearest override up
    /// the tree) before and after, in one transaction: clearing an override
    /// under an ancestor that is `auto` leaves it `auto`.
    pub fn set_budget_mode(&self, id: &str, mode: Option<&str>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let in_force = |tx: &Connection| -> Result<Option<String>> {
            Ok(tx
                .query_row(
                    "WITH RECURSIVE up(id, depth) AS (
                         SELECT ?1, 0
                         UNION
                         SELECT t.parent_id, up.depth + 1 FROM tasks t JOIN up ON t.id = up.id
                         WHERE t.parent_id IS NOT NULL AND up.depth < ?2
                     )
                     SELECT b.mode FROM up JOIN task_budgets b ON b.task_id = up.id
                     WHERE b.mode IS NOT NULL ORDER BY up.depth LIMIT 1",
                    params![id, MAX_HOPS],
                    |row| row.get(0),
                )
                .optional()?)
        };
        let before = in_force(&tx)?;
        tx.execute(
            "INSERT INTO task_budgets (task_id, mode) VALUES (?1, ?2)
             ON CONFLICT(task_id) DO UPDATE SET mode = excluded.mode",
            params![id, mode],
        )?;
        let after = in_force(&tx)?;
        // No override anywhere is the global mode, which is not in the index:
        // a row set to a mode of its own that is not `auto` is away from it.
        let was_auto = before.as_deref() == Some("auto") || before.is_none();
        let away = was_auto && after.as_deref() != Some("auto") && after != before;
        if away {
            tx.execute(
                "WITH RECURSIVE sub(id, depth) AS (
                     SELECT ?1, 0
                     UNION
                     SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id
                     LEFT JOIN task_budgets b ON b.task_id = t.id
                     WHERE sub.depth < ?2 AND b.mode IS NULL
                 )
                 UPDATE task_budgets SET consulted = 0
                 WHERE task_id IN (SELECT id FROM sub)",
                params![id, MAX_HOPS],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Start what was told and asked over (`warned`, `consulted`,
    /// `net_reported`) in `id`'s row and in every row below it that inherits
    /// its mode (one under another override keeps its own, and so does
    /// everything below that). For a mode that changed whether budgets are
    /// enforced: a row paused at 100% under `on`, resumed while `off` and
    /// back `on` over its limit is told again, not paused in silence.
    pub fn restart_told(&self, id: &str) -> Result<()> {
        self.conn().execute(
            "WITH RECURSIVE sub(id, depth) AS (
                 SELECT ?1, 0
                 UNION
                 SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id
                 LEFT JOIN task_budgets b ON b.task_id = t.id
                 WHERE sub.depth < ?2 AND b.mode IS NULL
             )
             UPDATE task_budgets SET warned = 0, consulted = 0, net_reported = 0
             WHERE task_id IN (SELECT id FROM sub)",
            params![id, MAX_HOPS],
        )?;
        Ok(())
    }

    /// Add to what `id` itself has used; a task with no limit of its own
    /// still counts toward its ancestors'.
    pub fn charge(&self, id: &str, secs: i64, turns: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO task_budgets (task_id, used_secs, used_turns) VALUES (?1, ?2, ?3)
             ON CONFLICT(task_id) DO UPDATE SET
               used_secs = used_secs + excluded.used_secs,
               used_turns = used_turns + excluded.used_turns",
            params![id, secs, turns],
        )?;
        Ok(())
    }

    /// What `id` and everything below it have used:
    /// (seconds, turns).
    pub fn subtree_used(&self, id: &str) -> Result<(i64, i64)> {
        subtree_used_in(&self.conn(), id)
    }

    /// The budget threshold `id` is at, by `level` of its row and what its
    /// subtree has used, both read afresh under one write lock (M21): at
    /// 100 it is paused, by its budget, and a threshold not told yet is
    /// recorded as told. With what was read, and whether this call is the
    /// one that recorded it; `None` with no budget row. So a limit changed
    /// meanwhile is checked as it now is, and of two checks crossing the
    /// same threshold at once only one tells it.
    ///
    /// With `net`, the row is under `auto`: a threshold newly crossed is also
    /// claimed for one classifier consultation (`consulted`), unless the
    /// safety net is spent, when the row is `on` for it and the first check
    /// to see that claims the one report of it (`net_reported`).
    pub fn check_budget(
        &self,
        id: &str,
        level: impl Fn(&BudgetRow, (i64, i64)) -> u8,
        net: Option<Net>,
    ) -> Result<Option<BudgetCheck>> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(row) = budget_in(&tx, id)? else {
            return Ok(None);
        };
        let used = subtree_used_in(&tx, id)?;
        let at = level(&row, used);
        if at >= 100 {
            set_run_state_in(&tx, id, RunState::Paused, Some(&Setter::Budget))?;
        }
        let newly = at > row.warned;
        if newly {
            // A new crossing is a new question: no earlier hold carries over.
            tx.execute(
                "UPDATE task_budgets SET warned = ?2, held = 0 WHERE task_id = ?1",
                params![id, at],
            )?;
        }
        let mut consult = None;
        let mut net_hit = false;
        if let (Some(net), true, true) = (net, newly, at >= 80) {
            match net.spent(&row, used, at) {
                false if at > row.consulted => {
                    tx.execute(
                        "UPDATE task_budgets SET consulted = ?2 WHERE task_id = ?1",
                        params![id, at],
                    )?;
                    consult = Some(at);
                }
                true if !row.net_reported => {
                    tx.execute(
                        "UPDATE task_budgets SET net_reported = 1 WHERE task_id = ?1",
                        params![id],
                    )?;
                    net_hit = true;
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok(Some(BudgetCheck {
            row,
            used,
            level: at,
            newly,
            consult,
            net_hit,
        }))
    }

    /// Grow `id`'s limits to `to`, as a classifier consulted at `level` on
    /// the row as `saw` it decided, if it is still so: same limits, same
    /// grows, and the threshold still the one it was asked about (`warned`
    /// and `consulted`), read under the write lock. A human change, or
    /// another check, in between leaves the row alone and this false. Adds
    /// one to `grows`, tells the thresholds again, keeps the base.
    pub fn grow_budget(
        &self,
        id: &str,
        saw: &BudgetRow,
        level: u8,
        to: (Option<i64>, Option<i64>),
        last_decision: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(row) = budget_in(&tx, id)? else {
            return Ok(false);
        };
        if (row.max_secs, row.max_turns, row.grows) != (saw.max_secs, saw.max_turns, saw.grows)
            || row.warned != level
            || row.consulted != level
        {
            return Ok(false);
        }
        tx.execute(
            "UPDATE task_budgets SET max_secs = ?2, max_turns = ?3, grows = grows + 1,
               warned = 0, consulted = 0, held = 0, last_decision = ?4 WHERE task_id = ?1",
            params![id, to.0, to.1, last_decision],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Put `id`'s limits and grows as an earlier auto growth left them, base
    /// untouched. For tests of what a row that has grown does.
    #[cfg(test)]
    pub fn set_grown(&self, id: &str, secs: Option<i64>, turns: Option<i64>, grows: i64) {
        self.conn()
            .execute(
                "UPDATE task_budgets SET max_secs = ?2, max_turns = ?3, grows = ?4
                 WHERE task_id = ?1",
                params![id, secs, turns, grows],
            )
            .unwrap();
    }

    /// Pause `id` by its budget as the classifier's decision (stop or ask)
    /// at `level`, if the row is still as it `saw` it: the check and the
    /// pause in one write lock, so a human's change, or a switch to `off`
    /// (which tells everything over), in the meantime leaves everything as
    /// it is and this false. A task a person paused or stopped keeps that;
    /// only the hold and the decision are recorded.
    ///
    /// `held` records the pause as the classifier's own decision, which a
    /// grow above does not undo; a mechanical stop (no room above, a grow
    /// that does not cover) is not, so one that gives room frees it. False
    /// too, and nothing written, when a person or a node holds the task:
    /// that is theirs.
    pub fn hold_budget(
        &self,
        id: &str,
        saw: &BudgetRow,
        level: u8,
        last_decision: &str,
        held: bool,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(row) = budget_in(&tx, id)? else {
            return Ok(false);
        };
        if (row.max_secs, row.max_turns, row.grows) != (saw.max_secs, saw.max_turns, saw.grows)
            || row.warned != level
            || row.consulted != level
        {
            return Ok(false);
        }
        let Some(task) = get_task_in(&tx, id)? else {
            return Ok(false);
        };
        let theirs = task.run_state != RunState::Run && task.run_state_by != Some(Setter::Budget);
        if theirs {
            return Ok(false);
        }
        set_run_state_in(&tx, id, RunState::Paused, Some(&Setter::Budget))?;
        tx.execute(
            "UPDATE task_budgets SET held = ?3, last_decision = ?2 WHERE task_id = ?1",
            params![id, last_decision, held],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Record what the classifier last decided about `id`'s budget, as JSON
    /// (see [`BudgetRow::last_decision`]).
    pub fn set_last_decision(&self, id: &str, json: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE task_budgets SET last_decision = ?2 WHERE task_id = ?1",
            params![id, json],
        )?;
        Ok(())
    }

    /// Claim the one report that `id` passed the auto-growth limit: true for
    /// the caller that first does so since a human last set the limits.
    pub fn claim_net_report(&self, id: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE task_budgets SET net_reported = 1 WHERE task_id = ?1 AND net_reported = 0",
            params![id],
        )? > 0)
    }

    /// Record the last threshold told about `id`'s budget: 0, 80 or 100.
    pub fn set_warned(&self, id: &str, level: u8) -> Result<()> {
        self.conn().execute(
            "UPDATE task_budgets SET warned = ?2 WHERE task_id = ?1",
            params![id, level],
        )?;
        Ok(())
    }

    /// Set `id`'s own run state. `Run` (a resume) takes no setter and always
    /// applies; whether the caller may is its own check. Otherwise the state
    /// never drops in severity, and the setter changes only to one that
    /// outranks it: user, then root, then the node nearest the root, then
    /// budget, whether or not the state rises. So a user's stop outlives a
    /// later pause, a user's pause made a stop by a node is still the user's
    /// to resume, and so is a node's stop the user then pauses.
    pub fn set_run_state(&self, id: &str, state: RunState, by: Option<&Setter>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        set_run_state_in(&tx, id, state, by)?;
        tx.commit()?;
        Ok(())
    }

    /// Set `id` running again, if its own run state and setter are still
    /// `checked`, what the caller's right to resume it was checked against,
    /// and its subtree is still within its budget: false, and nothing
    /// written, when a pause or stop changed them since, or a charge used
    /// the budget up (a budget's pause of a row a node holds already leaves
    /// the row as it was). `inert`: its budget mode is `off`, so its limits
    /// are not looked at.
    pub fn resume_run_state(
        &self,
        id: &str,
        checked: (RunState, Option<&Setter>),
        inert: bool,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(task) = get_task_in(&tx, id)? else {
            bail!("task {id} is not in the index");
        };
        if (task.run_state, task.run_state_by.as_ref()) != checked {
            return Ok(false);
        }
        if let Some(row) = budget_in(&tx, id)?.filter(|_| !inert) {
            let (secs, turns) = subtree_used_in(&tx, id)?;
            if row.max_secs.is_some_and(|max| secs >= max)
                || row.max_turns.is_some_and(|max| turns >= max)
            {
                return Ok(false);
            }
        }
        tx.execute(
            "UPDATE tasks SET run_state = ?2, run_state_by = NULL WHERE id = ?1",
            params![id, RunState::Run.as_str()],
        )?;
        tx.execute(
            "UPDATE task_budgets SET held = 0 WHERE task_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The run state that applies to `id`: the most severe over it and its
    /// ancestors, with the nearest task holding it (`None` while it runs).
    pub fn effective_run_state(&self, id: &str) -> Result<(RunState, Option<TaskRecord>)> {
        let conn = self.conn();
        let Some(task) = get_task_in(&conn, id)? else {
            bail!("task {id} is not in the index");
        };
        let mut held: Option<TaskRecord> = None;
        for node in std::iter::once(task).chain(ancestors_in(&conn, id)?) {
            let more = held.as_ref().map_or(RunState::Run, |h| h.run_state);
            if node.run_state > more {
                held = Some(node);
            }
        }
        Ok(match held {
            Some(holder) => (holder.run_state, Some(holder)),
            None => (RunState::Run, None),
        })
    }

    /// Queue `id` to start once a `max_live` slot frees; a task queued
    /// already keeps its place. True when it was not queued already.
    pub fn queue_start(&self, id: &str, at: i64) -> Result<bool> {
        let inserted = self.conn().execute(
            "INSERT INTO task_start_queue (task_id, queued_at) VALUES (?1, ?2)
             ON CONFLICT(task_id) DO NOTHING",
            params![id, at],
        )?;
        Ok(inserted == 1)
    }

    /// The queued tasks, oldest first.
    pub fn queued_starts(&self) -> Result<Vec<TaskRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM task_start_queue q JOIN tasks t ON t.id = q.task_id
             ORDER BY q.queued_at, q.rowid",
            prefixed_columns("t")
        ))?;
        let rows = stmt.query_map([], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// When task `id`'s start was queued, if it is.
    pub fn queued_at(&self, id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT queued_at FROM task_start_queue WHERE task_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn unqueue(&self, id: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM task_start_queue WHERE task_id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Remove the rows of `ids`, in order, all or nothing: a parent may not
    /// go before its children, so the caller lists leaves first.
    pub fn delete_rows_leaves_first(&self, ids: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in ids {
            delete_task_in(&tx, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Why `rows` cannot be written now, if it cannot (see
    /// [`move_refusal_in`]). [`Database::apply_move`] checks again as it
    /// writes; this is for refusing before any work.
    pub fn check_move(&self, rows: &MoveRows) -> Result<()> {
        match move_refusal_in(&self.conn(), rows)? {
            Some(why) => bail!(why),
            None => Ok(()),
        }
    }

    /// Write the move `rows`, all or nothing, once it is checked again under
    /// the write lock: the movers' parent, each node's grant, the setters
    /// rewritten, and with `deleting`, its reports moved to `to`, what it
    /// used kept, and its row gone. Returns the ids of the reports moved; without
    /// `deleting`, those are the movers' open asks to their old parent.
    pub fn apply_move(&self, rows: &MoveRows) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(why) = move_refusal_in(&tx, rows)? {
            bail!(why);
        }
        // A mover that is not being reparented by a delete keeps the asks it
        // put to its old parent: they go with it to the new one.
        let mut moved = Vec::new();
        for id in &rows.movers {
            if rows.deleting.is_none() {
                let old: Option<String> = tx.query_row(
                    "SELECT parent_id FROM tasks WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )?;
                if let Some(old) = old {
                    let asks: Vec<i64> = tx
                        .prepare(&format!(
                            "SELECT r.id FROM task_reports r WHERE r.task_id = ?1
                             AND r.to_id = ?2 AND r.needs_user = 0 AND {OPEN_ASK} ORDER BY r.id"
                        ))?
                        .query_map(params![id, old], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?;
                    for ask in &asks {
                        tx.execute(
                            "UPDATE task_reports SET to_id = ?2 WHERE id = ?1",
                            params![ask, rows.to],
                        )?;
                    }
                    moved.extend(asks);
                }
            }
            tx.execute(
                "UPDATE tasks SET parent_id = ?2 WHERE id = ?1",
                params![id, rows.to],
            )?;
        }
        for (id, _, grant) in &rows.grants {
            tx.execute("DELETE FROM task_grants WHERE task_id = ?1", params![id])?;
            let caps: Vec<&str> = grant.iter().map(String::as_str).collect();
            insert_grants_in(&tx, id, &caps)?;
        }
        for (id, _, setter) in &rows.setters {
            tx.execute(
                "UPDATE tasks SET run_state_by = ?2 WHERE id = ?1",
                params![id, setter.as_str()],
            )?;
        }
        if let Some(deleting) = &rows.deleting {
            // Before its row goes, or the cascade takes its children's
            // history with it.
            moved = tx
                .prepare("SELECT id FROM task_reports WHERE to_id = ?1 ORDER BY id")?
                .query_map(params![deleting], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            tx.execute(
                "UPDATE task_reports SET to_id = ?2 WHERE to_id = ?1",
                params![deleting, rows.to],
            )?;
            delete_task_in(&tx, deleting)?;
        }
        tx.commit()?;
        Ok(moved)
    }
}

/// Remove task `id`'s row. What it used goes to its parent
/// ([`keep_spend_in`]); its anchors and the reports it sent go too, which
/// no foreign key takes since a review's id may stand in `task_id` as well.
fn delete_task_in(conn: &Connection, id: &str) -> Result<()> {
    keep_spend_in(conn, id)?;
    conn.execute("DELETE FROM task_anchors WHERE task_id = ?1", params![id])?;
    conn.execute("DELETE FROM task_reports WHERE task_id = ?1", params![id])?;
    conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
    Ok(())
}

/// Add what task `id` used to its parent's use, before `id`'s row goes and
/// its budget row with it: what a deleted task spent still counts toward
/// every budget above it.
fn keep_spend_in(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO task_budgets (task_id, used_secs, used_turns)
         SELECT t.parent_id, b.used_secs, b.used_turns
         FROM tasks t JOIN task_budgets b ON b.task_id = t.id
         WHERE t.id = ?1 AND t.parent_id IS NOT NULL
           AND (b.used_secs > 0 OR b.used_turns > 0)
         ON CONFLICT(task_id) DO UPDATE SET
           used_secs = used_secs + excluded.used_secs,
           used_turns = used_turns + excluded.used_turns",
        params![id],
    )?;
    Ok(())
}

fn insert_grants_in(conn: &Connection, id: &str, caps: &[&str]) -> Result<()> {
    for cap in caps {
        conn.execute(
            "INSERT OR IGNORE INTO task_grants (task_id, capability) VALUES (?1, ?2)",
            params![id, cap],
        )?;
    }
    Ok(())
}

fn insert_brief_in(conn: &Connection, brief: &TaskBriefRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO task_briefs (task_id, goal, done_when, created_by)
         VALUES (?1, ?2, ?3, ?4)",
        params![brief.task_id, brief.goal, brief.done_when, brief.created_by],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::RepoRecord;

    fn open() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("index.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn notify_resolves_from_what_was_set_then_quiet_then_who_started_it() {
        let flags = |started_by: Option<&str>, quiet: bool, notify: Option<bool>| NotifyFlags {
            started_by: started_by.map(str::to_string),
            quiet,
            notify,
        };
        // (started_by, quiet, notify) -> resolved
        for (by, quiet, notify, want) in [
            (Some("user"), false, None, true),
            (Some("t1"), false, None, false),
            (None, false, None, false),
            (Some("user"), true, None, false),
            (Some("t1"), true, None, false),
            (Some("user"), false, Some(false), false),
            (Some("t1"), false, Some(true), true),
            (Some("user"), true, Some(true), true),
        ] {
            assert_eq!(
                flags(by, quiet, notify).resolved(),
                want,
                "{by:?} {quiet} {notify:?}"
            );
        }
        assert_eq!(flags(Some("user"), false, None).unusual(), None);
        assert_eq!(flags(Some("t1"), false, Some(true)).unusual(), Some(true));
        assert_eq!(
            flags(Some("user"), false, Some(false)).unusual(),
            Some(false)
        );
    }

    #[test]
    fn notify_round_trips_and_the_first_input_only_fills_an_unset_one() {
        let (_dir, db) = open();
        db.insert_task(&task("t", "t", 1)).unwrap();
        assert_eq!(db.task_notify_flags("t").unwrap().notify, None);
        for set in [Some(true), Some(false), None] {
            db.set_task_notify("t", set).unwrap();
            assert_eq!(db.task_notify_flags("t").unwrap().notify, set);
        }
        assert!(db.default_task_notify_on("t").unwrap());
        assert_eq!(db.task_notify_flags("t").unwrap().notify, Some(true));
        // Explicit off stays off.
        db.set_task_notify("t", Some(false)).unwrap();
        assert!(!db.default_task_notify_on("t").unwrap());
        assert_eq!(db.task_notify_flags("t").unwrap().notify, Some(false));
        // A quiet task from before stays quiet.
        db.set_task_quiet("t", true).unwrap();
        db.set_task_notify("t", None).unwrap();
        assert!(!db.default_task_notify_on("t").unwrap());
        assert!(!db.task_notify_flags("t").unwrap().resolved());
        assert!(db.set_task_notify("nope", None).is_err());
    }

    fn repo(id: &str) -> RepoRecord {
        RepoRecord {
            id: id.into(),
            trunk_path: format!("/store/{id}"),
            remote_url: format!("https://{id}.git"),
            default_branch: "main".into(),
        }
    }

    fn task(id: &str, slug: &str, last_activity: i64) -> TaskRecord {
        TaskRecord {
            id: id.into(),
            slug: slug.into(),
            name: slug.replace('-', " "),
            project: None,
            kind: TaskKind::Work,
            state: TaskState::Active,
            created_at: 100,
            last_activity,
            parent_id: None,
            placement: Placement::Local,
            run_state: RunState::Run,
            run_state_by: None,
            max_children: None,
        }
    }

    fn worktree(task_id: &str, dir_name: &str, branch: Option<&str>) -> TaskWorktreeRecord {
        TaskWorktreeRecord {
            id: 0,
            task_id: task_id.into(),
            repo_id: "github.com/acme/api".into(),
            dir_name: dir_name.into(),
            branch: branch.map(Into::into),
            created_branch: branch.is_some(),
            head_oid: None,
            stash_ref: None,
            pr_number: None,
            created_at: 100,
        }
    }

    fn pr(task_id: &str, number: u64, updated_at: &str) -> TaskPrRecord {
        TaskPrRecord {
            task_id: task_id.into(),
            repo_id: "github.com/acme/api".into(),
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/acme/api/pull/{number}"),
            state: "OPEN".into(),
            is_draft: false,
            additions: 1,
            deletions: 2,
            updated_at: updated_at.into(),
        }
    }

    #[test]
    fn tasks_round_trip_and_list_by_activity() {
        let (_dir, db) = open();
        db.insert_task(&task("a", "first", 10)).unwrap();
        let mut review = task("b", "second", 30);
        review.kind = TaskKind::Work;
        review.project = Some("web".into());
        db.insert_task(&review).unwrap();
        db.insert_task(&task("c", "third", 20)).unwrap();

        assert_eq!(db.get_task("b").unwrap(), Some(review.clone()));
        assert_eq!(db.get_task_by_slug("second").unwrap(), Some(review));
        assert!(db.get_task("missing").unwrap().is_none());

        let slugs = |tasks: Vec<TaskRecord>| tasks.into_iter().map(|t| t.slug).collect::<Vec<_>>();
        assert_eq!(
            slugs(db.list_tasks(None).unwrap()),
            ["second", "third", "first"]
        );

        db.set_task_state("c", TaskState::Archived).unwrap();
        assert_eq!(
            slugs(db.list_tasks(Some(TaskState::Active)).unwrap()),
            ["second", "first"]
        );
        assert_eq!(
            slugs(db.list_tasks(Some(TaskState::Archived)).unwrap()),
            ["third"]
        );

        db.touch_task("a", 50).unwrap();
        db.touch_task("a", 5).unwrap();
        assert_eq!(db.get_task("a").unwrap().unwrap().last_activity, 50);
    }

    #[test]
    fn a_fork_base_is_kept_per_task_and_goes_with_it() {
        let (_dir, db) = open();
        db.insert_task(&task("a", "first", 1)).unwrap();
        assert_eq!(db.task_fork_base("a").unwrap(), None);
        db.set_task_fork_base("a", "base-1", Path::new("/w/one"))
            .unwrap();
        db.set_task_fork_base("a", "base-2", Path::new("/w/two"))
            .unwrap();
        assert_eq!(
            db.task_fork_base("a").unwrap(),
            Some(("base-2".to_string(), PathBuf::from("/w/two")))
        );
        assert_eq!(db.task_fork_base("other").unwrap(), None);
    }

    #[test]
    fn a_warmup_hold_is_released_once_and_leaves_its_note() {
        let (_dir, db) = open();
        db.insert_task(&task("a", "first", 1)).unwrap();
        db.insert_task(&task("b", "second", 2)).unwrap();
        db.hold_warmup("a", "prof", "repo", 7, 100).unwrap();
        db.hold_warmup("b", "prof", "repo", 7, 200).unwrap();
        assert!(db.warming_up("a").unwrap());
        assert_eq!(db.warmup_build_pid("prof", "repo").unwrap(), Some(7));
        assert_eq!(
            db.warmup_builds().unwrap(),
            [("prof".to_string(), "repo".to_string(), 7, 100)]
        );
        // Build 7 is replaced by 8: those waiting on it follow, and a
        // finisher of 7 alone finds none.
        db.repoint_warmup("prof", "repo", 7, 8).unwrap();
        assert!(db
            .warmup_waiters("prof", "repo", Some(7), None)
            .unwrap()
            .is_empty());
        assert_eq!(
            db.warmup_waiters("prof", "repo", Some(8), None)
                .unwrap()
                .len(),
            2
        );
        db.repoint_warmup("prof", "repo", 8, 7).unwrap();
        let waiting: Vec<_> = db
            .warmup_waiters("prof", "repo", None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(waiting, ["a", "b"]);
        assert!(db.release_warmup("a", Some("warmup failed: x")).unwrap());
        // The second release finds nothing to release.
        assert!(!db.release_warmup("a", None).unwrap());
        assert!(!db.warming_up("a").unwrap());
        assert_eq!(
            db.warmup_note("a").unwrap().as_deref(),
            Some("warmup failed: x")
        );
        assert_eq!(db.warming_up_ids().unwrap(), ["b"]);
        assert_eq!(db.warmup_note("b").unwrap(), None);
        db.note_warmup("b", "prof", "repo", "no repo").unwrap();
        assert!(!db.warming_up("b").unwrap());
    }

    #[test]
    fn slugs_are_unique() {
        let (_dir, db) = open();
        db.insert_task(&task("a", "same", 1)).unwrap();
        assert!(db.insert_task(&task("b", "same", 1)).is_err());
    }

    #[test]
    fn task_worktrees_are_added_updated_and_removed() {
        let (_dir, db) = open();
        db.upsert_repo(&repo("github.com/acme/api")).unwrap();
        db.insert_task(&task("t", "work", 1)).unwrap();

        let id = db
            .insert_task_worktree(&worktree("t", "api", Some("feat")))
            .unwrap();
        db.insert_task_worktree(&worktree("t", "api-2", None))
            .unwrap();
        // Directory names are unique within a task.
        assert!(db
            .insert_task_worktree(&worktree("t", "api", None))
            .is_err());

        let rows = db.list_task_worktrees("t").unwrap();
        assert_eq!(
            rows.iter().map(|w| w.dir_name.as_str()).collect::<Vec<_>>(),
            ["api", "api-2"]
        );
        assert_eq!(rows[0].id, id);

        let mut archived = rows[0].clone();
        archived.head_oid = Some("abc".into());
        archived.stash_ref = Some("refs/plete/stash/t/api".into());
        archived.pr_number = Some(42);
        db.update_task_worktree(&archived).unwrap();
        assert_eq!(db.get_task_worktree("t", "api").unwrap(), Some(archived));

        let holders = db
            .task_worktrees_on_branch("github.com/acme/api", "feat")
            .unwrap();
        assert_eq!(holders.len(), 1);
        assert_eq!(holders[0].task_id, "t");
        assert_eq!(
            db.task_worktrees_of_repo("github.com/acme/api")
                .unwrap()
                .len(),
            2
        );
        assert!(db
            .task_worktrees_of_repo("github.com/acme/web")
            .unwrap()
            .is_empty());

        db.delete_task_worktree("t", "api").unwrap();
        assert!(db.get_task_worktree("t", "api").unwrap().is_none());
        assert_eq!(db.list_task_worktrees("t").unwrap().len(), 1);
    }

    #[test]
    fn a_task_worktree_needs_a_known_repo() {
        let (_dir, db) = open();
        db.insert_task(&task("t", "work", 1)).unwrap();
        assert!(db
            .insert_task_worktree(&worktree("t", "api", None))
            .is_err());
    }

    #[test]
    fn sessions_keep_their_parent_and_only_move_forward() {
        let (_dir, db) = open();
        db.insert_task(&task("t", "work", 1)).unwrap();
        let first = TaskSessionRecord {
            session_id: "s1".into(),
            task_id: "t".into(),
            parent_id: None,
            name: "work".into(),
            created_at: 10,
            last_activity: 10,
        };
        db.upsert_task_session(&first).unwrap();
        db.upsert_task_session(&TaskSessionRecord {
            session_id: "s2".into(),
            parent_id: Some("s1".into()),
            created_at: 20,
            last_activity: 20,
            ..first.clone()
        })
        .unwrap();
        // Seen again later, by a hook that knows nothing of the parent.
        db.upsert_task_session(&TaskSessionRecord {
            name: "renamed".into(),
            last_activity: 5,
            ..first.clone()
        })
        .unwrap();

        let sessions = db.list_task_sessions("t").unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "s2");
        assert_eq!(sessions[0].parent_id.as_deref(), Some("s1"));
        assert_eq!(sessions[1].name, "renamed");
        assert_eq!(sessions[1].last_activity, 10);

        db.touch_task_session("s1", 30).unwrap();
        assert_eq!(db.list_task_sessions("t").unwrap()[0].session_id, "s1");
    }

    #[test]
    fn there_is_one_assistant_and_it_is_never_listed() {
        let (_dir, db) = open();
        assert!(db.get_assistant_task().unwrap().is_none());
        let mut assistant = task("a", "assistant", 50);
        assistant.kind = TaskKind::Assistant;
        db.insert_task(&assistant).unwrap();
        db.insert_task(&task("w", "work", 10)).unwrap();
        assert_eq!(db.get_assistant_task().unwrap(), Some(assistant.clone()));
        let listed: Vec<String> = db
            .list_tasks(None)
            .unwrap()
            .into_iter()
            .map(|t| t.slug)
            .collect();
        assert_eq!(listed, ["work"]);
        // Found by id, as its hooks look it up.
        assert_eq!(db.get_task("a").unwrap(), Some(assistant));
        let mut second = task("b", "assistant-2", 1);
        second.kind = TaskKind::Assistant;
        assert!(db.insert_task(&second).is_err());
    }

    #[test]
    fn there_is_one_setup_agent_and_it_is_never_listed() {
        let (_dir, db) = open();
        assert!(db.get_setup_task().unwrap().is_none());
        let mut setup = task("s", "setup", 50);
        setup.kind = TaskKind::Setup;
        db.insert_task(&setup).unwrap();
        db.insert_task(&task("w", "work", 10)).unwrap();
        assert_eq!(db.get_setup_task().unwrap(), Some(setup.clone()));
        let listed: Vec<String> = db
            .list_tasks(None)
            .unwrap()
            .into_iter()
            .map(|t| t.slug)
            .collect();
        assert_eq!(listed, ["work"]);
        assert_eq!(db.get_task("s").unwrap(), Some(setup));
        let mut second = task("b", "setup-2", 1);
        second.kind = TaskKind::Setup;
        assert!(db.insert_task(&second).is_err());
    }

    #[test]
    fn one_session_at_most_is_primary() {
        let (_dir, db) = open();
        db.insert_task(&task("t", "work", 1)).unwrap();
        db.insert_task(&task("u", "other", 1)).unwrap();
        for (id, task_id) in [("s1", "t"), ("s2", "t"), ("s3", "u")] {
            db.upsert_task_session(&TaskSessionRecord {
                session_id: id.into(),
                task_id: task_id.into(),
                parent_id: None,
                name: "x".into(),
                created_at: 1,
                last_activity: 1,
            })
            .unwrap();
        }
        assert_eq!(db.primary_session("t").unwrap(), None);
        db.set_primary_session("t", Some("s1")).unwrap();
        db.set_primary_session("u", Some("s3")).unwrap();
        assert_eq!(db.primary_session("t").unwrap().as_deref(), Some("s1"));
        db.set_primary_session("t", Some("s2")).unwrap();
        assert_eq!(db.primary_session("t").unwrap().as_deref(), Some("s2"));
        // Another task's mark is its own.
        assert_eq!(db.primary_session("u").unwrap().as_deref(), Some("s3"));
        db.set_primary_session("t", None).unwrap();
        assert_eq!(db.primary_session("t").unwrap(), None);

        db.rename_task_session("s1", "planning").unwrap();
        db.delete_task_session("s2").unwrap();
        let sessions = db.list_task_sessions("t").unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, "planning");
    }

    #[test]
    fn pr_history_is_upserted() {
        let (_dir, db) = open();
        db.insert_task(&task("t", "work", 1)).unwrap();
        db.upsert_task_pr(&pr("t", 1, "2026-01-01T00:00:00Z"))
            .unwrap();
        db.upsert_task_pr(&pr("t", 2, "2026-02-01T00:00:00Z"))
            .unwrap();
        let mut merged = pr("t", 1, "2026-03-01T00:00:00Z");
        merged.state = "MERGED".into();
        merged.additions = 10;
        db.upsert_task_pr(&merged).unwrap();

        let prs = db.list_task_prs("t").unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0], merged);
        assert_eq!(prs[1].number, 2);

        assert_eq!(db.tasks_with_pr("github.com/acme/api", 1).unwrap(), ["t"]);
        assert!(db
            .tasks_with_pr("github.com/acme/web", 1)
            .unwrap()
            .is_empty());
        assert!(db
            .tasks_with_pr("github.com/acme/api", 3)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn deleting_a_task_takes_everything_it_owns() {
        let (_dir, db) = open();
        db.upsert_repo(&repo("github.com/acme/api")).unwrap();
        db.insert_task(&task("t", "work", 1)).unwrap();
        db.insert_task(&task("other", "other", 1)).unwrap();
        db.insert_task_worktree(&worktree("t", "api", None))
            .unwrap();
        db.insert_task_worktree(&worktree("other", "api", None))
            .unwrap();
        db.upsert_task_session(&TaskSessionRecord {
            session_id: "s".into(),
            task_id: "t".into(),
            parent_id: None,
            name: "work".into(),
            created_at: 1,
            last_activity: 1,
        })
        .unwrap();
        db.upsert_task_pr(&pr("t", 1, "2026-01-01T00:00:00Z"))
            .unwrap();

        db.delete_task("t").unwrap();
        assert!(db.get_task("t").unwrap().is_none());
        assert!(db.list_task_worktrees("t").unwrap().is_empty());
        assert!(db.list_task_sessions("t").unwrap().is_empty());
        assert!(db.list_task_prs("t").unwrap().is_empty());
        // Nothing of the other task's goes with it.
        assert_eq!(db.list_task_worktrees("other").unwrap().len(), 1);
    }

    /// The assistant, and a task under it.
    fn parent_and_child(db: &Database) {
        let mut assistant = task("a", "assistant", 1);
        assistant.kind = TaskKind::Assistant;
        db.insert_task(&assistant).unwrap();
        let mut child = task("c", "child", 1);
        child.parent_id = Some("a".into());
        db.insert_task(&child).unwrap();
    }

    #[test]
    fn a_task_keeps_its_parent() {
        let (_dir, db) = open();
        parent_and_child(&db);
        assert_eq!(
            db.get_task("c").unwrap().unwrap().parent_id.as_deref(),
            Some("a")
        );
        assert_eq!(db.get_task("a").unwrap().unwrap().parent_id, None);
        // The parent must exist.
        let mut orphan = task("o", "orphan", 1);
        orphan.parent_id = Some("missing".into());
        assert!(db.insert_task(&orphan).is_err());
    }

    #[test]
    fn a_report_kind_must_be_known() {
        let (_dir, db) = open();
        parent_and_child(&db);
        assert!(db
            .conn()
            .execute_batch(
                "INSERT INTO task_reports (task_id, to_id, kind, body, at)
                 VALUES ('c', 'a', 'other', 'x', 1);"
            )
            .is_err());
    }

    #[test]
    fn an_event_told_at_once_by_many_processes_is_recorded_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        parent_and_child(&Database::open(&path).unwrap());
        let start = std::sync::Barrier::new(8);
        let told: Vec<Option<i64>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        let db = Database::open(&path).unwrap();
                        start.wait();
                        db.insert_status_report_unless_told("c", "a", "idle", "idle 10m", 5, 6)
                            .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(told.iter().flatten().count(), 1, "{told:?}");

        let db = Database::open(&path).unwrap();
        // Told already: the same word since then.
        assert_eq!(
            db.insert_status_report_unless_told("c", "a", "idle", "idle 11m", 6, 7)
                .unwrap(),
            None
        );
        // Another event, or the same one since later, is news.
        let waiting = db
            .insert_status_report_unless_told("c", "a", "waiting", "waiting", 6, 7)
            .unwrap();
        assert!(waiting.is_some());
        let idle = db
            .insert_status_report_unless_told("c", "a", "idle", "idle 1m", 8, 8)
            .unwrap();
        assert!(idle > waiting);
        // Another event told between two sweeps of the same spell does not
        // make it news again.
        db.insert_status_report_unless_told("c", "a", "budget", "budget 80% used", i64::MAX, 9)
            .unwrap()
            .unwrap();
        assert_eq!(
            db.insert_status_report_unless_told("c", "a", "idle", "idle 2m", 8, 10)
                .unwrap(),
            None
        );
    }

    #[test]
    fn the_last_report_is_the_last_written_even_in_the_same_second() {
        let (_dir, db) = open();
        parent_and_child(&db);
        assert_eq!(db.last_report("c").unwrap(), None);
        let first = db
            .insert_report("c", "a", ReportKind::Status, "waiting", 5)
            .unwrap();
        let second = db
            .insert_report("c", "a", ReportKind::Progress, "half", 5)
            .unwrap();
        let third = db
            .insert_report("c", "a", ReportKind::Status, "idle", 5)
            .unwrap();
        assert!(first < second && second < third);

        let last = db.last_report("c").unwrap().unwrap();
        assert_eq!(
            last,
            TaskReportRecord {
                id: third,
                task_id: "c".into(),
                to_id: "a".into(),
                kind: ReportKind::Status,
                body: "idle".into(),
                at: 5,
                needs_user: false,
                answer: None,
                answered_by: None,
            }
        );
        assert_eq!(db.last_status_report("c").unwrap().unwrap().id, third);
        let own = db.last_own_report("c").unwrap().unwrap();
        assert_eq!((own.id, own.kind), (second, ReportKind::Progress));
        // Another task's reports are its own.
        assert_eq!(db.last_report("a").unwrap(), None);
    }

    #[test]
    fn reports_for_a_node_are_those_by_and_to_it_newest_first() {
        let (_dir, db) = open();
        parent_and_child(&db);
        let mut sibling = task("s", "sibling", 1);
        sibling.parent_id = Some("a".into());
        db.insert_task(&sibling).unwrap();
        let mut grandchild = task("g", "grandchild", 1);
        grandchild.parent_id = Some("c".into());
        db.insert_task(&grandchild).unwrap();
        let by = db
            .insert_report("c", "a", ReportKind::Progress, "half", 5)
            .unwrap();
        db.insert_report("s", "a", ReportKind::Done, "theirs", 6)
            .unwrap();
        let to = db
            .insert_report("g", "c", ReportKind::Question, "which?", 7)
            .unwrap();
        let last = db
            .insert_report("c", "a", ReportKind::Status, "idle", 8)
            .unwrap();
        let ids = |rows: Vec<TaskReportRecord>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(db.reports_for("c", 50).unwrap()), [last, to, by]);
        assert_eq!(ids(db.reports_for("c", 2).unwrap()), [last, to]);
        // The parent sees everything sent to it.
        assert_eq!(db.reports_for("a", 50).unwrap().len(), 3);
        assert!(db.reports_for("nobody", 50).unwrap().is_empty());
        // Only the node's own, newest first, however many were sent to it.
        assert_eq!(ids(db.reports_about("c", 50).unwrap()), [last, by]);
        assert_eq!(ids(db.reports_about("c", 1).unwrap()), [last]);
    }

    /// The assistant `a`, manager `m` under it, and `c` under `m`.
    fn ask_tree(db: &Database) {
        let mut assistant = task("a", "assistant", 1);
        assistant.kind = TaskKind::Assistant;
        db.insert_task(&assistant).unwrap();
        let mut manager = task("m", "m", 1);
        manager.kind = TaskKind::Work;
        manager.parent_id = Some("a".into());
        db.insert_task(&manager).unwrap();
        let mut child = task("c", "child", 1);
        child.parent_id = Some("m".into());
        db.insert_task(&child).unwrap();
    }

    fn open_ids(db: &Database, holder: Option<&str>) -> Vec<i64> {
        db.open_asks(holder)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    #[test]
    fn an_archived_askers_ask_is_not_open() {
        let (_dir, db) = open();
        ask_tree(&db);
        let q = db
            .insert_report("c", "m", ReportKind::Question, "v1?", 1)
            .unwrap();
        assert_eq!(open_ids(&db, None), [q]);
        db.set_task_state("c", TaskState::Archived).unwrap();
        assert!(open_ids(&db, None).is_empty());
        db.set_task_state("c", TaskState::Active).unwrap();
        assert_eq!(open_ids(&db, Some("m")), [q]);
    }

    #[test]
    fn an_ask_is_open_until_answered_or_the_asker_moves_on() {
        let (_dir, db) = open();
        ask_tree(&db);
        let q = db
            .insert_report("c", "m", ReportKind::Question, "v1?", 1)
            .unwrap();
        assert_eq!(open_ids(&db, None), [q]);
        // plete's own words while it waits do not close it.
        db.insert_report("c", "m", ReportKind::Status, "waiting", 2)
            .unwrap();
        assert_eq!(open_ids(&db, None), [q]);
        // Nor does progress ("still waiting on it").
        db.insert_report("c", "m", ReportKind::Progress, "kept v1", 3)
            .unwrap();
        assert_eq!(open_ids(&db, None), [q]);
        assert_eq!(db.last_closing_report("c").unwrap().unwrap().id, q);
        // Done does.
        let done = db
            .insert_report("c", "m", ReportKind::Done, "shipped", 3)
            .unwrap();
        assert!(open_ids(&db, None).is_empty());
        assert_eq!(db.last_closing_report("c").unwrap().unwrap().id, done);

        // Of two, only the second is open.
        db.insert_report("c", "m", ReportKind::Question, "a?", 4)
            .unwrap();
        let b = db
            .insert_report("c", "m", ReportKind::Blocked, "creds", 5)
            .unwrap();
        assert_eq!(open_ids(&db, None), [b]);
        let mq = db
            .insert_report("m", "a", ReportKind::Question, "budget?", 6)
            .unwrap();
        assert_eq!(open_ids(&db, None), [b, mq]);
        // By holder.
        assert_eq!(open_ids(&db, Some("m")), [b]);
        assert_eq!(open_ids(&db, Some("a")), [mq]);
        assert!(open_ids(&db, Some("c")).is_empty());

        // An answer closes it.
        let answered = db.answer_report(b, Some("m"), "use these", "m").unwrap();
        assert_eq!(
            (answered.answer.as_deref(), answered.answered_by.as_deref()),
            (Some("use these"), Some("m"))
        );
        assert_eq!(open_ids(&db, None), [mq]);
        assert_eq!(db.get_report(b).unwrap().unwrap(), answered);
        assert_eq!(db.get_report(999).unwrap(), None);
    }

    #[test]
    fn an_ask_is_escalated_once_and_only_by_its_holder() {
        let (_dir, db) = open();
        ask_tree(&db);
        let q = db
            .insert_report("c", "m", ReportKind::Question, "v1?", 1)
            .unwrap();
        // Not m's parent's to pass on.
        assert!(db.escalate_report(q, "a", "a", true).is_err());
        let row = db.escalate_report(q, "m", "a", false).unwrap();
        assert_eq!((row.to_id.as_str(), row.needs_user), ("a", false));
        // m holds it no longer.
        let refused = db.escalate_report(q, "m", "a", false).unwrap_err();
        assert!(
            refused.to_string().contains("changed meanwhile"),
            "{refused}"
        );
        // To the user: held by the assistant still.
        let row = db.escalate_report(q, "a", "a", true).unwrap();
        assert_eq!((row.to_id.as_str(), row.needs_user), ("a", true));
        assert!(db.escalate_report(q, "a", "a", true).is_err());
        assert_eq!(open_ids(&db, Some("a")), [q]);

        // A superseded ask goes nowhere.
        let q2 = db
            .insert_report("c", "m", ReportKind::Question, "v2?", 2)
            .unwrap();
        db.insert_report("c", "m", ReportKind::Done, "shipped", 3)
            .unwrap();
        assert!(db.escalate_report(q2, "m", "a", false).is_err());
        assert_eq!(db.get_report(q2).unwrap().unwrap().to_id, "m");
    }

    #[test]
    fn an_ask_is_answered_once_by_its_holder_or_the_user() {
        let (_dir, db) = open();
        ask_tree(&db);
        let q = db
            .insert_report("c", "m", ReportKind::Question, "v1?", 1)
            .unwrap();
        // Not the assistant's while m holds it.
        assert!(db.answer_report(q, Some("a"), "no", "a").is_err());
        db.escalate_report(q, "m", "a", false).unwrap();
        db.escalate_report(q, "a", "a", true).unwrap();
        // With the user now: not the assistant's either.
        assert!(db.answer_report(q, Some("a"), "no", "a").is_err());
        // The user answers whoever holds it.
        let row = db.answer_report(q, None, "drop it", "user").unwrap();
        assert_eq!(row.answered_by.as_deref(), Some("user"));
        let refused = db.answer_report(q, None, "again", "user").unwrap_err();
        assert!(
            refused.to_string().contains("changed meanwhile"),
            "{refused}"
        );
        assert_eq!(
            db.get_report(q).unwrap().unwrap().answer.as_deref(),
            Some("drop it")
        );
        // Nor is anything but an ask answered.
        let p = db
            .insert_report("c", "m", ReportKind::Progress, "half", 2)
            .unwrap();
        assert!(db.answer_report(p, None, "ok", "user").is_err());
    }

    #[test]
    fn a_brief_round_trips_and_goes_with_its_task() {
        let (_dir, db) = open();
        parent_and_child(&db);
        assert_eq!(db.get_brief("c").unwrap(), None);
        let brief = TaskBriefRecord {
            task_id: "c".into(),
            goal: "fix it".into(),
            done_when: Some("PR open".into()),
            created_by: "a".into(),
        };
        db.insert_brief(&brief).unwrap();
        assert_eq!(db.get_brief("c").unwrap(), Some(brief));
        db.insert_report("c", "a", ReportKind::Done, "ok", 1)
            .unwrap();

        db.delete_task("c").unwrap();
        assert_eq!(db.get_brief("c").unwrap(), None);
        assert_eq!(db.last_report("c").unwrap(), None);
    }

    /// Insert `id` under `parent`, of `kind`.
    fn node(db: &Database, id: &str, kind: TaskKind, parent: Option<&str>) {
        let mut rec = task(id, id, 1);
        rec.kind = kind;
        rec.parent_id = parent.map(Into::into);
        db.insert_task(&rec).unwrap();
    }

    /// The assistant `a`; under it the manager `m` and the worker `w1`;
    /// under `m` the manager `n` and the worker `w2`; under `n` the worker
    /// `w3`.
    fn tree(db: &Database) {
        node(db, "a", TaskKind::Assistant, None);
        node(db, "m", TaskKind::Work, Some("a"));
        node(db, "w1", TaskKind::Work, Some("a"));
        node(db, "n", TaskKind::Work, Some("m"));
        node(db, "w2", TaskKind::Work, Some("m"));
        node(db, "w3", TaskKind::Work, Some("n"));
    }

    fn ids(tasks: &[TaskRecord]) -> Vec<&str> {
        tasks.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn the_tree_is_walked_in_order_and_at_depth() {
        let (_dir, db) = open();
        tree(&db);
        assert_eq!(db.get_task("m").unwrap().unwrap().kind, TaskKind::Work);
        assert_eq!(ids(&db.children("a").unwrap()), ["m", "w1"]);
        assert_eq!(db.child_count("m", false).unwrap(), 2);
        db.set_task_state("w2", TaskState::Archived).unwrap();
        assert_eq!(db.child_count("m", true).unwrap(), 1);

        let below = db.descendants("a").unwrap();
        let below: Vec<(&str, u32)> = below.iter().map(|(t, d)| (t.id.as_str(), *d)).collect();
        assert_eq!(below, [("w3", 3), ("n", 2), ("w2", 2), ("m", 1), ("w1", 1)]);
        assert!(db.descendants("w3").unwrap().is_empty());

        assert_eq!(ids(&db.ancestors("w3").unwrap()), ["n", "m", "a"]);
        assert!(db.ancestors("a").unwrap().is_empty());
        assert_eq!(db.depth("w3").unwrap(), 3);
        assert_eq!(db.depth("a").unwrap(), 0);
        assert!(db.ancestors("missing").is_err());

        assert!(db.is_strict_descendant("w3", "m").unwrap());
        assert!(db.is_strict_descendant("w3", "a").unwrap());
        assert!(!db.is_strict_descendant("m", "m").unwrap());
        assert!(!db.is_strict_descendant("w1", "m").unwrap());
        assert!(!db.is_strict_descendant("m", "w3").unwrap());
    }

    #[test]
    fn a_broken_tree_is_an_error_not_a_short_one() {
        let (_dir, db) = open();
        tree(&db);
        // A cycle made by hand: a walk stops at the cap and says so.
        db.conn()
            .execute_batch("UPDATE tasks SET parent_id = 'w3' WHERE id = 'm';")
            .unwrap();
        let err = db.ancestors("w3").unwrap_err();
        assert!(err.to_string().contains("cycle"), "{err}");
        let err = db.descendants("m").unwrap_err();
        assert!(err.to_string().contains("cycle"), "{err}");
        assert!(db.is_strict_descendant("w3", "x").is_err());

        // A parent that is gone.
        let (_dir, db) = open();
        tree(&db);
        db.conn()
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DELETE FROM tasks WHERE id = 'm';
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();
        let err = db.ancestors("w3").unwrap_err();
        assert!(err.to_string().contains("gone"), "{err}");
        assert!(db.depth("w2").is_err());
    }

    #[test]
    fn grants_are_replaced_whole_and_go_with_the_task() {
        let (_dir, db) = open();
        tree(&db);
        assert!(db.grants("m").unwrap().is_empty());
        db.set_grants("m", &["worktree.add", "manager.create", "worktree.add"])
            .unwrap();
        assert_eq!(db.grants("m").unwrap(), ["manager.create", "worktree.add"]);
        db.set_grants("m", &["task.create"]).unwrap();
        assert_eq!(db.grants("m").unwrap(), ["task.create"]);
        db.set_grants("w3", &["worktree.add"]).unwrap();
        db.delete_task("w3").unwrap();
        assert!(db.grants("w3").unwrap().is_empty());
    }

    fn child(id: &str, parent: &str) -> TaskRecord {
        let mut rec = task(id, id, 1);
        rec.parent_id = Some(parent.into());
        rec
    }

    #[test]
    fn a_child_is_made_with_everything_or_nothing() {
        let (_dir, db) = open();
        tree(&db);
        let brief = TaskBriefRecord {
            task_id: "c".into(),
            goal: "fix it".into(),
            done_when: None,
            created_by: "m".into(),
        };
        db.insert_child(
            &child("c", "m"),
            &["worktree.add"],
            Some((Some(60), None)),
            None,
            Some(&brief),
            None,
        )
        .unwrap();
        assert_eq!(
            db.get_task("c").unwrap().unwrap().parent_id.as_deref(),
            Some("m")
        );
        assert_eq!(db.grants("c").unwrap(), ["worktree.add"]);
        assert_eq!(db.get_brief("c").unwrap(), Some(brief));
        let budget = db.budget("c").unwrap().unwrap();
        assert_eq!((budget.max_secs, budget.max_turns), (Some(60), None));

        // A brief for another task fails the insert, and nothing is left.
        let stray = TaskBriefRecord {
            task_id: "elsewhere".into(),
            goal: "x".into(),
            done_when: None,
            created_by: "m".into(),
        };
        assert!(db
            .insert_child(
                &child("d", "m"),
                &["worktree.add"],
                None,
                None,
                Some(&stray),
                None
            )
            .is_err());
        assert!(db.get_task("d").unwrap().is_none());
        assert!(db.grants("d").unwrap().is_empty());

        // Under a parent archived since the caller planned: refused.
        db.set_task_state("w3", TaskState::Archived).unwrap();
        db.set_task_state("n", TaskState::Archived).unwrap();
        let err = db
            .insert_child(&child("e", "n"), &[], None, None, None, None)
            .unwrap_err();
        assert!(err.to_string().contains("archived"), "{err}");
        assert!(db.get_task("e").unwrap().is_none());
        assert!(db
            .insert_child(&task("t", "t", 1), &[], None, None, None, None)
            .is_err());
    }

    #[test]
    fn two_makers_at_once_cannot_pass_the_fan_out() {
        for _ in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            tree(&Database::open(&path).unwrap());
            // `n` has one active child; room for one more.
            let start = std::sync::Barrier::new(2);
            let made: Vec<bool> = std::thread::scope(|s| {
                let handles: Vec<_> = ["x", "y"]
                    .into_iter()
                    .map(|id| {
                        let (path, start) = (&path, &start);
                        s.spawn(move || {
                            let db = Database::open(path).unwrap();
                            start.wait();
                            db.insert_child(&child(id, "n"), &[], None, None, None, Some(2))
                                .is_ok()
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert_eq!(made.iter().filter(|m| **m).count(), 1, "{made:?}");
            let db = Database::open(&path).unwrap();
            assert_eq!(db.child_count("n", true).unwrap(), 2);
        }
    }

    #[test]
    fn archive_and_unarchive_keep_the_tree_whole() {
        let (_dir, db) = open();
        tree(&db);
        let err = db.archive_task("n").unwrap_err();
        assert!(err.to_string().contains("active"), "{err}");
        // The check alone refuses alike, and writes nothing.
        let err = db.check_archive("n").unwrap_err();
        assert!(err.to_string().contains("1 active task under it"), "{err}");
        db.archive_task("w3").unwrap();
        db.archive_task("n").unwrap();
        assert_eq!(
            db.get_task("n").unwrap().unwrap().state,
            TaskState::Archived
        );

        // Not back under an archived parent.
        let err = db.unarchive_task("w3", None).unwrap_err();
        assert!(err.to_string().contains("archived"), "{err}");
        assert!(db.check_unarchive("w3", None).is_err());
        db.unarchive_task("n", None).unwrap();
        db.unarchive_task("w3", None).unwrap();
        assert_eq!(db.get_task("w3").unwrap().unwrap().state, TaskState::Active);

        // Not past the parent's fan-out: `m` at its limit of 2 (n, w2),
        // archive w2, add one, and w2 cannot come back.
        db.archive_task("w2").unwrap();
        db.insert_child(&child("w4", "m"), &[], None, None, None, Some(2))
            .unwrap();
        let err = db.unarchive_task("w2", Some(2)).unwrap_err();
        assert!(err.to_string().contains("limit of 2"), "{err}");
        assert!(db.check_unarchive("w2", Some(2)).is_err());
        db.check_unarchive("w2", Some(3)).unwrap();
        assert_eq!(
            db.get_task("w2").unwrap().unwrap().state,
            TaskState::Archived
        );
        db.unarchive_task("w2", Some(3)).unwrap();
        // A top-level task has no parent to check.
        db.insert_task(&task("t", "top", 1)).unwrap();
        db.archive_task("t").unwrap();
        db.unarchive_task("t", Some(1)).unwrap();
    }

    #[test]
    fn restarting_what_was_told_stops_at_an_override_and_stays_inside_the_subtree() {
        let (_dir, db) = open();
        tree(&db);
        node(&db, "w4", TaskKind::Work, Some("w3"));
        let told = |id: &str| {
            let r = db.budget(id).unwrap().unwrap();
            (r.warned, r.consulted, r.net_reported as i64)
        };
        let tell = |id: &str| {
            db.conn()
                .execute(
                    "UPDATE task_budgets SET warned = 100, consulted = 80, net_reported = 1
                     WHERE task_id = ?1",
                    [id],
                )
                .unwrap();
        };
        // m > n > w3 > w4; w1 is outside m. w3 has an override of its own,
        // w4 below it inherits that.
        for id in ["m", "n", "w3", "w4", "w1"] {
            db.set_budget_max(id, Some(600), None).unwrap();
        }
        db.set_budget_mode("w3", Some("auto")).unwrap();
        db.set_budget_mode("m", Some("on")).unwrap();
        for id in ["m", "n", "w3", "w4", "w1"] {
            tell(id);
        }
        // Setting a mode alone tells nothing over.
        db.set_budget_mode("m", Some("off")).unwrap();
        assert_eq!(told("m"), (100, 80, 1));
        // Restarting starts it over in m and what inherits it, and stops at
        // w3's override, and so below it (w4 inherits w3's, not m's).
        db.restart_told("m").unwrap();
        assert_eq!(told("m"), (0, 0, 0));
        assert_eq!(told("n"), (0, 0, 0));
        assert_eq!(told("w3"), (100, 80, 1), "its own override holds");
        assert_eq!(told("w4"), (100, 80, 1), "below an override");
        assert_eq!(told("w1"), (100, 80, 1), "outside m");
        // The limits stay.
        assert_eq!(db.budget("m").unwrap().unwrap().max_secs, Some(600));
        // A task with no row yet gets a limit-less one, and restarting it
        // is a no-op.
        db.set_budget_mode("w2", Some("off")).unwrap();
        db.restart_told("w2").unwrap();
        assert_eq!(db.budget("w2").unwrap().unwrap().max_secs, None);
    }

    #[test]
    fn a_human_limit_sets_the_base_and_a_mode_keeps_it() {
        let (_dir, db) = open();
        tree(&db);
        db.set_budget_mode("m", Some("auto")).unwrap();
        let row = db.budget("m").unwrap().unwrap();
        assert_eq!((row.mode.as_deref(), row.max_secs), (Some("auto"), None));
        db.set_budget_max("m", Some(600), None).unwrap();
        db.set_budget_mode("m", None).unwrap();
        let row = db.budget("m").unwrap().unwrap();
        assert_eq!(
            (row.mode, row.max_secs, row.base_secs),
            (None, Some(600), Some(600))
        );
        db.set_budget_mode("m", Some("off")).unwrap();
        db.set_budget_max("m", Some(900), None).unwrap();
        let row = db.budget("m").unwrap().unwrap();
        assert_eq!(
            (row.mode.as_deref(), row.base_secs),
            (Some("off"), Some(900))
        );
    }

    #[test]
    fn a_child_is_made_with_its_budget_and_mode_in_one_row() {
        let (_dir, db) = open();
        tree(&db);
        for (id, budget, mode) in [
            ("a1", Some((Some(60), None)), Some("off")),
            ("a2", None, Some("auto")),
            ("a3", Some((None, Some(5))), None),
            ("a4", None, None),
        ] {
            let mut rec = task(id, id, 1);
            rec.parent_id = Some("m".into());
            db.insert_child(&rec, &[], budget, mode, None, None)
                .unwrap();
        }
        let row = |id: &str| db.budget(id).unwrap();
        let a1 = row("a1").unwrap();
        assert_eq!(
            (a1.max_secs, a1.base_secs, a1.mode.as_deref()),
            (Some(60), Some(60), Some("off"))
        );
        let a2 = row("a2").unwrap();
        assert_eq!(
            (a2.max_secs, a2.max_turns, a2.mode.as_deref()),
            (None, None, Some("auto"))
        );
        assert_eq!(row("a3").unwrap().mode, None);
        assert!(row("a4").is_none());
    }

    #[test]
    fn budgets_count_a_whole_subtree() {
        let (_dir, db) = open();
        tree(&db);
        assert_eq!(db.budget("m").unwrap(), None);
        assert_eq!(db.subtree_used("m").unwrap(), (0, 0));
        db.set_budget_max("m", Some(600), Some(10)).unwrap();
        // Use is counted whether or not the task has a limit of its own.
        db.charge("m", 10, 1).unwrap();
        db.charge("w3", 20, 2).unwrap();
        db.charge("w3", 5, 1).unwrap();
        db.charge("w2", 100, 1).unwrap();
        db.charge("w1", 1000, 9).unwrap();
        assert_eq!(db.subtree_used("m").unwrap(), (135, 5));
        assert_eq!(db.subtree_used("n").unwrap(), (25, 3));
        assert_eq!(db.subtree_used("a").unwrap(), (1135, 14));
        let own = db.budget("w3").unwrap().unwrap();
        assert_eq!((own.max_secs, own.used_secs, own.used_turns), (None, 25, 3));

        db.set_warned("m", 80).unwrap();
        assert_eq!(db.budget("m").unwrap().unwrap().warned, 80);
        assert!(db.set_warned("m", 50).is_err());
        // A new limit keeps the use and tells the thresholds afresh.
        db.set_budget_max("m", Some(1200), None).unwrap();
        assert_eq!(
            db.budget("m").unwrap().unwrap(),
            BudgetRow {
                max_secs: Some(1200),
                max_turns: None,
                used_secs: 10,
                used_turns: 1,
                base_secs: Some(1200),
                ..BudgetRow::default()
            }
        );
        // A deleted task's use stays with its parent, and so above it.
        db.delete_task("w2").unwrap();
        assert_eq!(db.subtree_used("m").unwrap(), (135, 5));
        assert_eq!(db.subtree_used("a").unwrap(), (1135, 14));
        db.delete_rows_leaves_first(&["w3".into(), "n".into()])
            .unwrap();
        assert_eq!(db.subtree_used("m").unwrap(), (135, 5));
        let own = db.budget("m").unwrap().unwrap();
        assert_eq!((own.used_secs, own.used_turns), (135, 5));
        assert!(db.set_budget_max("m", Some(0), None).is_err());
    }

    #[test]
    fn the_most_severe_run_state_above_a_task_holds_it() {
        let (_dir, db) = open();
        tree(&db);
        assert_eq!(db.effective_run_state("w3").unwrap(), (RunState::Run, None));

        db.set_run_state("m", RunState::Paused, Some(&Setter::Root))
            .unwrap();
        let (state, holder) = db.effective_run_state("w3").unwrap();
        assert_eq!(
            (state, holder.map(|h| h.id)),
            (RunState::Paused, Some("m".into()))
        );
        db.set_run_state("n", RunState::Paused, Some(&Setter::Node("m".into())))
            .unwrap();
        let (_, holder) = db.effective_run_state("w3").unwrap();
        assert_eq!(holder.map(|h| h.id).as_deref(), Some("n"));
        db.set_run_state("w3", RunState::Stopped, Some(&Setter::Node("n".into())))
            .unwrap();
        let (state, holder) = db.effective_run_state("w3").unwrap();
        assert_eq!(
            (state, holder.map(|h| h.id)),
            (RunState::Stopped, Some("w3".into()))
        );
        assert_eq!(db.effective_run_state("w1").unwrap(), (RunState::Run, None));

        let rec = db.get_task("n").unwrap().unwrap();
        assert_eq!(rec.run_state, RunState::Paused);
        assert_eq!(rec.run_state_by, Some(Setter::Node("m".into())));
    }

    #[test]
    fn a_run_state_never_drops_and_keeps_its_higher_setter() {
        let (_dir, db) = open();
        tree(&db);
        let state = |id: &str| {
            let t = db.get_task(id).unwrap().unwrap();
            (t.run_state, t.run_state_by)
        };
        db.set_run_state("w3", RunState::Stopped, Some(&Setter::User))
            .unwrap();
        db.set_run_state("w3", RunState::Paused, Some(&Setter::Budget))
            .unwrap();
        assert_eq!(state("w3"), (RunState::Stopped, Some(Setter::User)));
        db.set_run_state("w3", RunState::Stopped, Some(&Setter::Root))
            .unwrap();
        assert_eq!(state("w3"), (RunState::Stopped, Some(Setter::User)));

        // At the same severity a higher setter takes over, a lower one not.
        db.set_run_state("n", RunState::Paused, Some(&Setter::Budget))
            .unwrap();
        db.set_run_state("n", RunState::Paused, Some(&Setter::Node("n".into())))
            .unwrap();
        assert_eq!(
            state("n"),
            (RunState::Paused, Some(Setter::Node("n".into())))
        );
        db.set_run_state("n", RunState::Paused, Some(&Setter::Node("m".into())))
            .unwrap();
        assert_eq!(
            state("n"),
            (RunState::Paused, Some(Setter::Node("m".into())))
        );
        db.set_run_state("n", RunState::Paused, Some(&Setter::Node("n".into())))
            .unwrap();
        db.set_run_state("n", RunState::Paused, Some(&Setter::Budget))
            .unwrap();
        assert_eq!(
            state("n"),
            (RunState::Paused, Some(Setter::Node("m".into())))
        );
        db.set_run_state("n", RunState::Paused, Some(&Setter::Root))
            .unwrap();
        assert_eq!(state("n"), (RunState::Paused, Some(Setter::Root)));
        // More severe wins whoever sets it, but keeps the higher setter.
        db.set_run_state("n", RunState::Stopped, Some(&Setter::Budget))
            .unwrap();
        assert_eq!(state("n"), (RunState::Stopped, Some(Setter::Root)));
        // A user's pause made a stop by a node stays the user's.
        db.set_run_state("w2", RunState::Paused, Some(&Setter::User))
            .unwrap();
        db.set_run_state("w2", RunState::Stopped, Some(&Setter::Node("m".into())))
            .unwrap();
        assert_eq!(state("w2"), (RunState::Stopped, Some(Setter::User)));
        // A node's stop the user then pauses stays a stop, the user's now.
        db.set_run_state("w3", RunState::Run, None).unwrap();
        db.set_run_state("w3", RunState::Stopped, Some(&Setter::Node("m".into())))
            .unwrap();
        db.set_run_state("w3", RunState::Paused, Some(&Setter::User))
            .unwrap();
        assert_eq!(state("w3"), (RunState::Stopped, Some(Setter::User)));
        // A higher setter raising it takes over.
        db.set_run_state("w1", RunState::Paused, Some(&Setter::Budget))
            .unwrap();
        db.set_run_state("w1", RunState::Stopped, Some(&Setter::User))
            .unwrap();
        assert_eq!(state("w1"), (RunState::Stopped, Some(Setter::User)));

        // A resume clears it; whether the caller may is not the index's call.
        db.set_run_state("w3", RunState::Run, None).unwrap();
        assert_eq!(state("w3"), (RunState::Run, None));
        assert!(db
            .set_run_state("w3", RunState::Run, Some(&Setter::User))
            .is_err());
        assert!(db.set_run_state("w3", RunState::Paused, None).is_err());
        assert!(db
            .set_run_state("missing", RunState::Paused, Some(&Setter::User))
            .is_err());
    }

    #[test]
    fn a_resume_applies_only_to_the_run_state_it_checked() {
        let (_dir, db) = open();
        tree(&db);
        let state = |id: &str| {
            let t = db.get_task(id).unwrap().unwrap();
            (t.run_state, t.run_state_by)
        };
        let by_m = Setter::Node("m".into());
        db.set_run_state("n", RunState::Paused, Some(&by_m))
            .unwrap();
        // The user paused it again after m's right to resume was checked.
        db.set_run_state("n", RunState::Paused, Some(&Setter::User))
            .unwrap();
        assert!(!db
            .resume_run_state("n", (RunState::Paused, Some(&by_m)), false)
            .unwrap());
        assert_eq!(state("n"), (RunState::Paused, Some(Setter::User)));
        assert!(db
            .resume_run_state("n", (RunState::Paused, Some(&Setter::User)), false)
            .unwrap());
        assert_eq!(state("n"), (RunState::Run, None));
    }

    #[test]
    fn a_resume_is_refused_once_a_charge_uses_the_budget_up() {
        let (_dir, db) = open();
        tree(&db);
        let by_m = Setter::Node("m".into());
        db.set_run_state("n", RunState::Paused, Some(&by_m))
            .unwrap();
        db.set_budget_max("n", None, Some(2)).unwrap();
        db.charge("n", 0, 1).unwrap();
        // Checked under the limit; then a turn below it uses the budget up.
        // The budget's pause leaves m's row as it was, so only the budget
        // itself tells the resume.
        db.charge("n", 0, 1).unwrap();
        db.set_run_state("n", RunState::Paused, Some(&Setter::Budget))
            .unwrap();
        assert!(!db
            .resume_run_state("n", (RunState::Paused, Some(&by_m)), false)
            .unwrap());
        let n = db.get_task("n").unwrap().unwrap();
        assert_eq!(
            (n.run_state, n.run_state_by),
            (RunState::Paused, Some(by_m.clone()))
        );
        // An inert row (its mode is off) is not looked at.
        assert!(db
            .resume_run_state("n", (RunState::Paused, Some(&by_m)), true)
            .unwrap());
        assert_eq!(db.get_task("n").unwrap().unwrap().run_state, RunState::Run);
    }

    #[test]
    fn starts_wait_in_order_and_keep_their_place() {
        let (_dir, db) = open();
        tree(&db);
        assert!(db.queued_starts().unwrap().is_empty());
        assert!(db.queue_start("w2", 20).unwrap());
        assert!(db.queue_start("w3", 10).unwrap());
        assert!(db.queue_start("w1", 20).unwrap());
        assert!(!db.queue_start("w3", 30).unwrap());
        assert_eq!(ids(&db.queued_starts().unwrap()), ["w3", "w2", "w1"]);
        db.unqueue("w2").unwrap();
        assert_eq!(ids(&db.queued_starts().unwrap()), ["w3", "w1"]);
        db.delete_task("w1").unwrap();
        assert_eq!(ids(&db.queued_starts().unwrap()), ["w3"]);
    }

    #[test]
    fn a_subtree_is_deleted_leaves_first_or_not_at_all() {
        let (_dir, db) = open();
        tree(&db);
        // Parent before child: refused, and nothing goes.
        assert!(db
            .delete_rows_leaves_first(&["n".into(), "w3".into()])
            .is_err());
        assert!(db.get_task("w3").unwrap().is_some());
        let leaves_first: Vec<String> = db
            .descendants("m")
            .unwrap()
            .into_iter()
            .map(|(t, _)| t.id)
            .chain(["m".to_string()])
            .collect();
        db.delete_rows_leaves_first(&leaves_first).unwrap();
        assert_eq!(ids(&db.children("a").unwrap()), ["w1"]);
    }

    /// The move of `movers` under `to` as planned now: each subtree node
    /// keeping its grant, no setter rewritten, no fan-out limit.
    fn move_rows(db: &Database, movers: &[&str], to: &str, deleting: Option<&str>) -> MoveRows {
        let mut grants = Vec::new();
        for mover in movers {
            let mut subtree = vec![mover.to_string()];
            subtree.extend(
                db.descendants(mover)
                    .unwrap()
                    .into_iter()
                    .map(|(t, _)| t.id),
            );
            for id in subtree {
                let stored = db.grants(&id).unwrap();
                grants.push((id, stored.clone(), stored));
            }
        }
        let from = match deleting {
            Some(_) => None,
            None => db.get_task(movers[0]).unwrap().unwrap().parent_id,
        };
        MoveRows {
            movers: movers.iter().map(|m| m.to_string()).collect(),
            to: to.into(),
            deleting: deleting.map(Into::into),
            fan_out: None,
            max_depth: None,
            from,
            grants,
            setters: Vec::new(),
        }
    }

    /// Deleting `m` with `--reparent`: its children, the archived one too,
    /// go under the assistant with the history sent to `m`, what `m` used
    /// is kept, grants are cut as planned, a setter `m` was is rewritten,
    /// and `m` itself goes; the archived child does not count toward the
    /// fan-out.
    #[test]
    fn a_reparenting_delete_moves_the_children_and_what_was_sent_to_it() {
        let (_dir, db) = open();
        tree(&db);
        db.set_task_state("w2", TaskState::Archived).unwrap();
        let asked = db
            .insert_report("w2", "m", ReportKind::Question, "v1?", 1)
            .unwrap();
        let heard = db
            .insert_report("n", "m", ReportKind::Progress, "half", 2)
            .unwrap();
        db.insert_report("m", "a", ReportKind::Progress, "m's own", 3)
            .unwrap();
        let deep = db
            .insert_report("w3", "n", ReportKind::Question, "deep?", 4)
            .unwrap();
        db.charge("m", 10, 2).unwrap();
        db.set_grants("n", &["pr.merge", "task.create"]).unwrap();
        db.set_run_state("n", RunState::Paused, Some(&Setter::Node("m".into())))
            .unwrap();

        let mut rows = move_rows(&db, &["n", "w2"], "a", Some("m"));
        for (id, _, grant) in &mut rows.grants {
            if id == "n" {
                *grant = vec!["task.create".into()];
            }
        }
        rows.setters = vec![("n".into(), Setter::Node("m".into()), Setter::User)];
        // w1 and n are active under the assistant after: one too many for 1.
        rows.fan_out = Some(1);
        let e = db.apply_move(&rows).unwrap_err().to_string();
        assert!(
            e.contains("may have 1 active task under it; it has 1, and 1"),
            "{e}"
        );
        assert!(db.get_task("m").unwrap().is_some());
        rows.fan_out = Some(2);
        db.check_move(&rows).unwrap();

        assert_eq!(db.apply_move(&rows).unwrap(), [asked, heard]);
        assert!(db.get_task("m").unwrap().is_none());
        assert_eq!(ids(&db.children("a").unwrap()), ["n", "w1", "w2"]);
        assert_eq!(
            db.get_task("w2").unwrap().unwrap().state,
            TaskState::Archived
        );
        let to_of = |id: i64| -> String {
            db.conn()
                .query_row("SELECT to_id FROM task_reports WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(to_of(asked), "a");
        assert_eq!(to_of(heard), "a");
        assert_eq!(to_of(deep), "n");
        assert!(db.reports_for("m", 10).unwrap().is_empty());
        assert_eq!(db.budget("a").unwrap().unwrap().used_secs, 10);
        assert_eq!(db.grants("n").unwrap(), ["task.create"]);
        let n = db.get_task("n").unwrap().unwrap();
        assert_eq!(
            (n.run_state, n.run_state_by),
            (RunState::Paused, Some(Setter::User))
        );
    }

    /// A move that was fine when planned is refused as it is written once
    /// another move made it a cycle (A under B, then B under A), moved the
    /// task from where it was planned, or the depth limit is passed; and
    /// the moved task's open ask to its old parent follows it.
    #[test]
    fn a_stale_move_is_refused_as_a_cycle_or_a_changed_parent_or_too_deep() {
        let (_dir, db) = open();
        tree(&db);
        let ask = db
            .insert_report("w3", "n", ReportKind::Question, "deep?", 1)
            .unwrap();
        let into_m = move_rows(&db, &["w1"], "m", None);
        let into_w1 = move_rows(&db, &["m"], "w1", None);
        db.apply_move(&into_w1).unwrap();
        let e = db.apply_move(&into_m).unwrap_err().to_string();
        assert!(e.contains("cannot move under itself"), "{e}");
        assert_eq!(
            db.get_task("w1").unwrap().unwrap().parent_id.as_deref(),
            Some("a")
        );

        // w3 is planned away from n; then it moves elsewhere, its ask with it.
        let planned = move_rows(&db, &["w3"], "w2", None);
        let moved = db.apply_move(&move_rows(&db, &["w3"], "a", None)).unwrap();
        assert_eq!(moved, [ask]);
        assert_eq!(db.get_report(ask).unwrap().unwrap().to_id, "a");
        let e = db.apply_move(&planned).unwrap_err().to_string();
        assert!(e.contains("changed since"), "{e}");

        // The new parent filled up since the plan, as the lock sees it.
        let mut full = move_rows(&db, &["n"], "w2", None);
        full.fan_out = Some(1);
        node(&db, "late", TaskKind::Work, Some("w2"));
        let e = db.apply_move(&full).unwrap_err().to_string();
        assert!(e.contains("may have 1 active task under it"), "{e}");
        // Or was archived.
        db.set_task_state("w2", TaskState::Archived).unwrap();
        let e = db.apply_move(&full).unwrap_err().to_string();
        assert!(e.contains("w2 is archived"), "{e}");
        db.set_task_state("w2", TaskState::Active).unwrap();

        // Now a > w1 > m > (n, w2): n under w2 sits 4 levels down.
        let mut deeper = move_rows(&db, &["n"], "w2", None);
        deeper.max_depth = Some(3);
        let e = db.check_move(&deeper).unwrap_err().to_string();
        assert!(e.contains("`[tasks] max_depth` is 3"), "{e}");
        deeper.max_depth = Some(4);
        db.check_move(&deeper).unwrap();
        // A delete's reparent only shortens the tree, so the limit does not
        // bind it: w1 goes, and m (3 levels down) moves up to the assistant.
        let mut up = move_rows(&db, &["m"], "a", Some("w1"));
        up.max_depth = Some(1);
        db.check_move(&up).unwrap();
    }

    /// Each invariant refuses on its own, before and as it writes, and a
    /// refusal writes nothing.
    #[test]
    fn a_move_is_refused_by_each_invariant_and_writes_nothing() {
        let (_dir, db) = open();
        tree(&db);
        node(&db, "top", TaskKind::Work, None);
        node(&db, "solo", TaskKind::Work, None);
        node(&db, "fe", TaskKind::Work, Some("a"));
        node(&db, "old", TaskKind::Work, Some("a"));
        db.set_task_state("old", TaskState::Archived).unwrap();
        let refused = |rows: &MoveRows, why: &str| {
            let before: Vec<Option<String>> = ["w1", "w2", "n", "top"]
                .iter()
                .map(|id| db.get_task(id).unwrap().unwrap().parent_id)
                .collect();
            let e = db.check_move(rows).unwrap_err().to_string();
            assert!(e.contains(why), "{why}: {e}");
            let e = db.apply_move(rows).unwrap_err().to_string();
            assert!(e.contains(why), "{why}: {e}");
            let after: Vec<Option<String>> = ["w1", "w2", "n", "top"]
                .iter()
                .map(|id| db.get_task(id).unwrap().unwrap().parent_id)
                .collect();
            assert_eq!(before, after, "{why}");
        };
        refused(
            &move_rows(&db, &["a"], "fe", None),
            "the assistant is the root",
        );
        refused(
            &move_rows(&db, &["top"], "fe", None),
            "task top has no parent",
        );
        refused(
            &move_rows(&db, &["w2"], "solo", None),
            "solo is not under the assistant",
        );
        refused(&move_rows(&db, &["w2"], "old", None), "old is archived");
        let mut full = move_rows(&db, &["w2", "n"], "fe", None);
        full.fan_out = Some(1);
        refused(&full, "fe may have 1 active task under it; it has 0, and 2");
        // `m` must lose all its children, not some.
        refused(&move_rows(&db, &["n"], "a", Some("m")), "changed since");

        // A new parent narrowed since the plan: `fe` holds nothing, so a
        // node planned to keep a capability would hold more than it.
        let mut wide = move_rows(&db, &["w2"], "fe", None);
        wide.grants[0].2 = vec!["task.create".into()];
        refused(&wide, "changed since");

        // Into a stopped manager, and out of a paused one.
        db.set_run_state("fe", RunState::Stopped, Some(&Setter::User))
            .unwrap();
        refused(
            &move_rows(&db, &["w1"], "fe", None),
            "task w1 is running where it is, and would be stopped under fe",
        );
        db.set_run_state("m", RunState::Paused, Some(&Setter::Root))
            .unwrap();
        refused(
            &move_rows(&db, &["n", "w2"], "a", Some("m")),
            "task n is paused where it is, and would be running under a",
        );
        db.set_run_state("m", RunState::Run, None).unwrap();

        // A grant, the subtree or a setter changed since the plan.
        let rows = move_rows(&db, &["n", "w2"], "a", Some("m"));
        db.set_grants("w3", &["pr.comment"]).unwrap();
        refused(&rows, "changed since");
        let rows = move_rows(&db, &["n", "w2"], "a", Some("m"));
        node(&db, "w4", TaskKind::Work, Some("n"));
        refused(&rows, "changed since");
        let rows = move_rows(&db, &["n", "w2"], "a", Some("m"));
        db.set_run_state("w3", RunState::Paused, Some(&Setter::Node("m".into())))
            .unwrap();
        refused(&rows, "changed since");
    }
}
