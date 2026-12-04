//! `plete report`: a task with a parent tells it how it is going, and a
//! node answers, passes on or lists the questions that reach it.

use anyhow::{bail, Result};

use crate::agent::age_label;
use crate::assistant;
use crate::cli::ReportCommands;
use crate::commands::task::printable_text;
use crate::context::App;
use crate::db::tasks::{ReportKind, TaskKind, TaskReportRecord};
use crate::manager;
use crate::messages::Delivered;
use crate::permissions::{self, Caller};
use crate::reports;
use crate::tasks::TASK_ID_ENV;

pub fn run(app: &App, what: ReportCommands) -> Result<()> {
    match what {
        ReportCommands::Progress { message, interrupt } => {
            send_kind(app, ReportKind::Progress, &message, interrupt)
        }
        ReportCommands::Done { message, interrupt } => {
            send_kind(app, ReportKind::Done, &message, interrupt)
        }
        ReportCommands::Blocked { message, interrupt } => {
            send_kind(app, ReportKind::Blocked, &message, interrupt)
        }
        ReportCommands::Question {
            message,
            signoff,
            interrupt,
        } => {
            let message = match signoff {
                true => format!("{}{message}", crate::reports::SIGNOFF_TAG),
                false => message,
            };
            send_kind(app, ReportKind::Question, &message, interrupt)
        }
        ReportCommands::Answer { id, message } => answer(app, id, &message),
        ReportCommands::Escalate { id } => escalate(app, id),
        ReportCommands::Ls => ls(app),
    }
}

fn send_kind(app: &App, kind: ReportKind, message: &str, interrupt: bool) -> Result<()> {
    let task = match permissions::caller(app)? {
        Caller::Node(task) => task,
        Caller::Review(review) => return send_review(app, &review, kind, message, interrupt),
        Caller::Root => bail!("the assistant has no parent; `plete notify` tells the user"),
        Caller::User => match crate::env::var(TASK_ID_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty())
        {
            Some(id) => match app.db.get_task(id.trim())? {
                Some(_) => bail!(
                    "this task has no parent; `plete report` is for tasks made under the assistant or a \
                     manager"
                ),
                None => bail!(
                    "${TASK_ID_ENV} is {}, which is no task plete knows; was it deleted?",
                    id.trim()
                ),
            },
            None => bail!("`plete report` runs inside a task's agent (${TASK_ID_ENV} is not set)"),
        },
    };
    let parent = match task.parent_id.as_deref() {
        Some(p) => app.db.get_task(p)?,
        None => None,
    };
    let refusal = match (interrupt, &parent) {
        (false, _) => None,
        (true, Some(p)) if p.kind == TaskKind::Assistant => {
            let action = format!(
                "interrupted the assistant with a {} report: {}",
                kind.as_str(),
                crate::render::summary(message)
            );
            permissions::may_interrupt(app, &Caller::Node(task.clone()), &action)?
        }
        (true, _) => Some(
            "only a report to the assistant interrupts it; one to a manager reaches it as any \
             report does"
                .to_string(),
        ),
    };
    // Progress is not worth a session of the parent's own: `send` says
    // which kinds are.
    let (id, delivered) = reports::send(
        app,
        &task,
        kind,
        message,
        true,
        interrupt && refusal.is_none(),
    )?;
    // `send` found the parent, so it is there.
    let to = match &parent {
        Some(parent) => manager::label(parent),
        None => "its parent".to_string(),
    };
    eprintln!("plete: reported {} to {to} (#{id})", kind.as_str());
    eprintln!(
        "{}",
        delivered_line(
            &to,
            "the report",
            &format!("report #{id} recorded, but not delivered"),
            &delivered
        )
    );
    not_an_interrupt(refusal, id)
}

/// The refusal of a report's `--interrupt`, if it was refused: report `id`
/// went all the same, so its sender must not send it again.
fn not_an_interrupt(refusal: Option<String>, id: i64) -> Result<()> {
    match refusal {
        None => Ok(()),
        Some(why) => bail!(
            "not an interrupt: {why}. Report #{id} went all the same, as any report does; do not \
             send it again"
        ),
    }
}

/// A review's agent reports to the task that asked for the review.
fn send_review(
    app: &App,
    review: &crate::db::reviews::ReviewRecord,
    kind: ReportKind,
    message: &str,
    interrupt: bool,
) -> Result<()> {
    let Some(asker) = review.requested_by.as_deref() else {
        bail!(
            "review {} was not asked for by a task, so there is no one to report to",
            review.label()
        );
    };
    let refusal = match interrupt {
        true => {
            let action = format!("interrupted the assistant with a {} report", kind.as_str());
            permissions::may_interrupt(app, &Caller::Review(Box::new(review.clone())), &action)?
        }
        false => None,
    };
    let (id, delivered) = reports::send_review(app, review, kind, message, true)?;
    let to = match app.db.get_task(asker)? {
        Some(parent) => manager::label(&parent),
        None => "the task that asked".to_string(),
    };
    eprintln!("plete: reported {} to {to} (#{id})", kind.as_str());
    eprintln!(
        "{}",
        delivered_line(
            &to,
            "the report",
            &format!("report #{id} recorded, but not delivered"),
            &delivered
        )
    );
    not_an_interrupt(refusal, id)
}

/// Who runs this, refused when it is the user's word and this is not the
/// user's own terminal: a top-level task's agent, or a window in one of
/// plete's sessions, is [`Caller::User`] too (R8).
fn caller_at_terminal(app: &App, doing: &str) -> Result<Caller> {
    let caller = permissions::caller(app)?;
    if caller == Caller::User && !permissions::at_terminal(app)? {
        bail!(
            "{doing} as you runs at your own terminal, outside plete's tmux sessions and any \
             task's pane"
        );
    }
    Ok(caller)
}

fn answer(app: &App, id: i64, message: &str) -> Result<()> {
    let caller = caller_at_terminal(app, "answering")?;
    let answered = reports::answer(app, &caller, id, message)?;
    let id = answered.row.id;
    let asker = answered.asker;
    let by = match caller {
        Caller::User => " (as the user)",
        Caller::Root | Caller::Node(_) | Caller::Review(_) => "",
    };
    eprintln!("plete: answered #{id} for {asker}{by}");
    eprintln!(
        "{}",
        delivered_line(
            &asker,
            "the answer",
            &format!("the answer to #{id} is kept, but not delivered to {asker}"),
            &answered.to_asker
        )
    );
    for (to, delivered) in &answered.copies {
        eprintln!(
            "{}",
            delivered_line(
                to,
                "its copy",
                &format!("the copy for {to} was not delivered"),
                delivered
            )
        );
    }
    Ok(())
}

fn escalate(app: &App, id: i64) -> Result<()> {
    let caller = permissions::caller(app)?;
    let escalated = reports::escalate(app, &caller, id)?;
    let id = escalated.row.id;
    let (Some(to), Some(delivered)) = (escalated.to, escalated.delivered) else {
        eprintln!("plete: #{id} is with the user now; notified");
        return Ok(());
    };
    let to = manager::label(&to);
    eprintln!("plete: passed #{id} to {to}");
    eprintln!(
        "{}",
        delivered_line(
            &to,
            "the question",
            &format!("#{id} is passed to {to}, but not delivered"),
            &delivered
        )
    );
    Ok(())
}

fn ls(app: &App) -> Result<()> {
    let caller = caller_at_terminal(app, "listing every open question")?;
    let held = reports::held(app, &caller)?;
    if held.is_empty() {
        eprintln!("plete: no open question reaches you");
        return Ok(());
    }
    let me = match &caller {
        Caller::User => None,
        Caller::Root => Some(manager::root(app)?.id),
        Caller::Node(task) => Some(task.id.clone()),
        Caller::Review(review) => Some(review.id.clone()),
    };
    for row in &held {
        print!("{}", listed(app, me.as_deref(), row)?);
    }
    Ok(())
}

/// Ask `row` as `plete report ls` lists it to `me` (None: the user): `#42
/// question task assistant/api/w 12m ago, with you`, then the question,
/// as written for the user, fenced as the asker's claim for an agent.
fn listed(app: &App, me: Option<&str>, row: &TaskReportRecord) -> Result<String> {
    let Some(asker) = reports::asker_name(app, &row.task_id)? else {
        return Ok(String::new());
    };
    let at = match (row.needs_user, me) {
        (true, None) => ", with you".to_string(),
        (true, Some(_)) => ", with the user".to_string(),
        (false, me) if me == Some(row.to_id.as_str()) => String::new(),
        (false, _) => {
            let holder = app
                .db
                .get_task(&row.to_id)?
                .map_or_else(|| "a deleted task".to_string(), |t| manager::label(&t));
            format!(", held by {holder}")
        }
    };
    let mut out = format!(
        "#{} {} {} {}{at}\n",
        row.id,
        row.kind.as_str(),
        asker.shown,
        age_label(row.at)
    );
    match me {
        None => {
            for line in printable_text(&row.body).lines() {
                out.push_str(&format!("  {line}\n"));
            }
        }
        Some(_) => {
            out.push_str(&assistant::fence_report(
                row.id,
                &asker.label,
                &asker.path,
                row.kind,
                &row.body,
            ));
            out.push('\n');
        }
    }
    Ok(out)
}

/// How `what` (`the report`, `the answer`) got to `to`, as a line for
/// stderr; `failed` says what was kept when it did not.
fn delivered_line(to: &str, what: &str, failed: &str, d: &Result<Delivered>) -> String {
    format!("plete: {}", delivered(to, what, failed, d))
}

/// [`delivered_line`] without its `plete: `, as the agents pane shows it.
pub(crate) fn delivered(to: &str, what: &str, failed: &str, d: &Result<Delivered>) -> String {
    match d {
        Ok(Delivered::Typed) => format!("typed into {to}'s session"),
        Ok(Delivered::Wake) => format!("delivered to {to}'s session"),
        Ok(Delivered::Queued) => {
            format!("{to} is busy, so {what} is queued; it gets it when it finishes or sits idle")
        }
        Ok(Delivered::Started) => format!("started a session of {to}'s with {what}"),
        Ok(Delivered::Held) => {
            format!("{to} is not running, so {what} waits for its next session")
        }
        Ok(Delivered::Stored) => {
            format!("kept for {to}, which reads it with `plete brief`; nothing was pushed to it")
        }
        Ok(Delivered::Paused) => {
            format!("{to} is paused or stopped, so {what} waits until it is resumed")
        }
        Ok(Delivered::StartQueued { live, max }) => {
            format!("{to} waits to start ({live}/{max} live), so {what} waits for its start")
        }
        Err(e) => format!("{failed}: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parsed(args: &[&str]) -> ReportCommands {
        let cli =
            crate::cli::Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied()))
                .unwrap();
        match cli.command {
            Some(crate::cli::Commands::Report { what }) => what,
            _ => panic!("not a report: {args:?}"),
        }
    }

    #[test]
    fn report_parses_its_kinds_and_the_question_commands() {
        assert_eq!(
            parsed(&["report", "done", "-x"]),
            ReportCommands::Done {
                message: "-x".into(),
                interrupt: false,
            }
        );
        assert_eq!(
            parsed(&["report", "answer", "42", "-1"]),
            ReportCommands::Answer {
                id: 42,
                message: "-1".into()
            }
        );
        assert_eq!(
            parsed(&["report", "escalate", "42"]),
            ReportCommands::Escalate { id: 42 }
        );
        assert_eq!(parsed(&["report", "ls"]), ReportCommands::Ls);
        for bad in [
            &["report", "status", "x"][..],
            &["report", "answer", "x", "y"],
            &["report", "escalate"],
        ] {
            assert!(
                crate::cli::Cli::try_parse_from(
                    std::iter::once("plete").chain(bad.iter().copied())
                )
                .is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_report_is_told_as_before_and_an_answer_in_its_own_words() {
        let queued = delivered_line(
            "manager api",
            "the report",
            "report #1 recorded, but not delivered",
            &Ok(Delivered::Queued),
        );
        assert_eq!(
            queued,
            "plete: manager api is busy, so the report is queued; it gets it when it finishes or \
             sits idle"
        );
        let failed = delivered_line(
            "task w",
            "the answer",
            "the answer to #4 is kept, but not delivered to task w",
            &Err(anyhow::anyhow!("no inbox")),
        );
        assert_eq!(
            failed,
            "plete: the answer to #4 is kept, but not delivered to task w: no inbox"
        );
    }
}
