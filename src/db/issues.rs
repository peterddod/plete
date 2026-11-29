//! The GitHub issue a task is linked to (schema v20): one row per task, in
//! its own table.

use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};

use super::Database;

/// A task's linked issue, as last read from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRow {
    /// `github.com/o/r`, as `task_prs` has it.
    pub repo_id: String,
    pub number: u64,
    /// GitHub's REST id, which the sub-issues API takes.
    pub issue_id: i64,
    pub url: String,
    pub title: String,
    /// `open` or `closed`.
    pub state: String,
    /// `completed`, `not_planned` or `reopened`, once closed.
    pub state_reason: Option<String>,
    /// Unix seconds of the last read; 0 when never.
    pub checked_at: i64,
    pub etag: Option<String>,
    /// plete made the issue (`task new --issue` with no number), as against
    /// linking one that was there.
    pub created_by_plete: bool,
}

impl IssueRow {
    pub fn closed(&self) -> bool {
        self.state == "closed"
    }

    /// `o/r`, the form `gh -R` takes.
    pub fn repo(&self) -> &str {
        self.repo_id
            .strip_prefix("github.com/")
            .unwrap_or(&self.repo_id)
    }

    /// `o/r#12`.
    pub fn short(&self) -> String {
        format!("{}#{}", self.repo(), self.number)
    }
}

const COLUMNS: &str =
    "repo_id, number, issue_id, url, title, state, state_reason, checked_at, etag, created_by_plete";

fn from_row(row: &Row<'_>, at: usize) -> rusqlite::Result<IssueRow> {
    Ok(IssueRow {
        repo_id: row.get(at)?,
        number: row.get::<_, i64>(at + 1)? as u64,
        issue_id: row.get(at + 2)?,
        url: row.get(at + 3)?,
        title: row.get(at + 4)?,
        state: row.get(at + 5)?,
        state_reason: row.get(at + 6)?,
        checked_at: row.get(at + 7)?,
        etag: row.get(at + 8)?,
        created_by_plete: row.get::<_, i64>(at + 9)? != 0,
    })
}

/// The slug and name of the live task holding `repo_id#number`, other than
/// `except`.
pub fn live_holder_in(
    conn: &rusqlite::Connection,
    repo_id: &str,
    number: u64,
    except: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT t.slug FROM task_issues i JOIN tasks t ON t.id = i.task_id
             WHERE i.repo_id = ?1 COLLATE NOCASE AND i.number = ?2 AND t.state <> 'archived'
               AND t.id <> ?3
             ORDER BY t.created_at LIMIT 1",
            params![repo_id, number as i64, except],
            |row| row.get(0),
        )
        .optional()?)
}

impl Database {
    /// Link task `task_id` to `row`, unless another live task holds the
    /// issue: checked and written under one write lock, as an index cannot
    /// see that a holder is archived.
    pub fn link_issue(&self, task_id: &str, row: &IssueRow) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(holder) = live_holder_in(&tx, &row.repo_id, row.number, task_id)? {
            bail!("{} is already the issue of task {holder}", row.short());
        }
        tx.execute(
            &format!(
                "INSERT INTO task_issues (task_id, {COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(task_id) DO UPDATE SET
                   repo_id = excluded.repo_id, number = excluded.number,
                   issue_id = excluded.issue_id, url = excluded.url,
                   title = excluded.title, state = excluded.state,
                   state_reason = excluded.state_reason,
                   checked_at = excluded.checked_at, etag = excluded.etag,
                   created_by_plete = excluded.created_by_plete"
            ),
            params![
                task_id,
                row.repo_id,
                row.number as i64,
                row.issue_id,
                row.url,
                row.title,
                row.state,
                row.state_reason,
                row.checked_at,
                row.etag,
                row.created_by_plete
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The issue task `task_id` is linked to, if any.
    pub fn task_issue(&self, task_id: &str) -> Result<Option<IssueRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM task_issues WHERE task_id = ?1"),
                params![task_id],
                |row| from_row(row, 0),
            )
            .optional()?)
    }

    /// Every task's linked issue, by task id.
    #[cfg(test)]
    pub fn task_issues(&self) -> Result<Vec<(String, IssueRow)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT task_id, {COLUMNS} FROM task_issues"))?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, from_row(row, 1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The slug of the live task holding `repo_id#number`, if one does.
    pub fn live_task_for_issue(&self, repo_id: &str, number: u64) -> Result<Option<String>> {
        live_holder_in(&self.conn(), repo_id, number, "")
    }

    /// The id of the live task holding `repo_id#number`, if one does.
    pub fn live_task_id_for_issue(&self, repo_id: &str, number: u64) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT t.id FROM task_issues i JOIN tasks t ON t.id = i.task_id
                 WHERE i.repo_id = ?1 COLLATE NOCASE AND i.number = ?2 AND t.state <> 'archived'
                 ORDER BY t.created_at LIMIT 1",
                params![repo_id, number as i64],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Record what a read of `task_id`'s issue found. `etag` is kept when
    /// `None` is given, so a read that brings none does not lose it.
    pub fn update_issue_state(
        &self,
        task_id: &str,
        title: &str,
        state: &str,
        state_reason: Option<&str>,
        checked_at: i64,
        etag: Option<&str>,
    ) -> Result<()> {
        self.conn().execute(
            "UPDATE task_issues SET title = ?2, state = ?3, state_reason = ?4,
                 checked_at = ?5, etag = COALESCE(?6, etag)
             WHERE task_id = ?1",
            params![task_id, title, state, state_reason, checked_at, etag],
        )?;
        Ok(())
    }

    /// A read found `task_id`'s issue unchanged.
    pub fn touch_issue(&self, task_id: &str, checked_at: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE task_issues SET checked_at = ?2 WHERE task_id = ?1",
            params![task_id, checked_at],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tasks::RunState;
    use crate::db::tasks::{TaskKind, TaskRecord, TaskState};
    use crate::placement::Placement;

    fn open() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("index.db")).unwrap();
        (dir, db)
    }

    fn task(db: &Database, id: &str) {
        db.insert_task(&TaskRecord {
            id: id.into(),
            slug: id.into(),
            name: id.into(),
            project: None,
            kind: TaskKind::Work,
            state: TaskState::Active,
            created_at: 1,
            last_activity: 1,
            parent_id: None,
            placement: Placement::Local,
            run_state: RunState::Run,
            run_state_by: None,
            max_children: None,
        })
        .unwrap();
    }

    fn issue(number: u64) -> IssueRow {
        IssueRow {
            repo_id: "github.com/o/r".into(),
            number,
            issue_id: 900 + number as i64,
            url: format!("https://github.com/o/r/issues/{number}"),
            title: "t".into(),
            state: "open".into(),
            state_reason: None,
            checked_at: 5,
            etag: None,
            created_by_plete: false,
        }
    }

    #[test]
    fn a_second_live_task_cannot_hold_an_issue() {
        let (_d, db) = open();
        task(&db, "a");
        task(&db, "b");
        db.link_issue("a", &issue(12)).unwrap();
        let err = db.link_issue("b", &issue(12)).unwrap_err().to_string();
        assert!(err.contains("o/r#12") && err.contains("task a"), "{err}");
        assert!(db.task_issue("b").unwrap().is_none());
        // Another issue is free, and so is the same task linking again.
        db.link_issue("b", &issue(13)).unwrap();
        db.link_issue("a", &issue(12)).unwrap();
    }

    #[test]
    fn an_archived_holder_frees_the_issue() {
        let (_d, db) = open();
        task(&db, "a");
        task(&db, "b");
        db.link_issue("a", &issue(12)).unwrap();
        db.archive_task("a").unwrap();
        assert_eq!(db.live_task_for_issue("github.com/o/r", 12).unwrap(), None);
        db.link_issue("b", &issue(12)).unwrap();
        // The archived task cannot come back while b holds it.
        let err = db.check_unarchive("a", None).unwrap_err().to_string();
        assert!(err.contains("task b holds o/r#12"), "{err}");
        db.archive_task("b").unwrap();
        db.unarchive_task("a", None).unwrap();
    }

    #[test]
    fn the_link_goes_with_its_task() {
        let (_d, db) = open();
        task(&db, "a");
        db.link_issue("a", &issue(12)).unwrap();
        db.conn()
            .execute_batch("PRAGMA foreign_keys = ON; DELETE FROM tasks WHERE id = 'a'")
            .unwrap();
        assert!(db.task_issues().unwrap().is_empty());
    }

    #[test]
    fn created_by_plete_is_kept_and_a_link_is_not_marked() {
        let (_d, db) = open();
        task(&db, "a");
        task(&db, "b");
        db.link_issue(
            "a",
            &IssueRow {
                created_by_plete: true,
                ..issue(12)
            },
        )
        .unwrap();
        db.link_issue("b", &issue(13)).unwrap();
        assert!(db.task_issue("a").unwrap().unwrap().created_by_plete);
        assert!(!db.task_issue("b").unwrap().unwrap().created_by_plete);
        // A read keeps the mark.
        db.update_issue_state("a", "t", "closed", None, 9, None)
            .unwrap();
        assert!(db.task_issue("a").unwrap().unwrap().created_by_plete);
    }

    #[test]
    fn a_read_updates_the_state_and_keeps_the_etag_it_was_not_given() {
        let (_d, db) = open();
        task(&db, "a");
        db.link_issue("a", &issue(12)).unwrap();
        db.update_issue_state("a", "new", "closed", Some("completed"), 9, Some("W/\"1\""))
            .unwrap();
        db.update_issue_state("a", "new", "closed", Some("completed"), 10, None)
            .unwrap();
        let row = db.task_issue("a").unwrap().unwrap();
        assert_eq!(
            (row.title.as_str(), row.state.as_str(), row.checked_at),
            ("new", "closed", 10)
        );
        assert_eq!(row.etag.as_deref(), Some("W/\"1\""));
        assert!(!row.created_by_plete);
        db.touch_issue("a", 20).unwrap();
        assert_eq!(db.task_issue("a").unwrap().unwrap().checked_at, 20);
    }
}
