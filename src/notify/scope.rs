//! Which of plete's own events in the tree tell the user (`[notify] events`):
//! what needs the user, what is stuck, and what a task the user takes an
//! interest in says.
//!
//! - An ask escalated to the user, and anything stuck, tells at any depth.
//! - A task's own asks (question, blocked, sign-off, a prompt it waits on)
//!   and its done tell when the task's `notify` is on: set by `plete task
//!   new --notify` or `plete task notify`, else on for a task the user
//!   started, and on once the user types into it or sends to it. A task
//!   under the assistant is not told of for being there.
//! - A review goes by who asked for it: the user's tells; another's does
//!   not, unless escalated.
//! - Progress and what passes between tasks never tell.
//!
//! What is not pushed is kept for `plete brief` ([`suppressed`]).
//! `[[notify.rules]]` then filter what is raised, or force it, as any
//! notification.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::{NotifyAction, NotifyLevel};
use crate::context::App;
use crate::db::reviews::ReviewRecord;
use crate::db::tasks::TaskRecord;
use crate::link::{self, Link};
use crate::worktrees::now_secs;

use super::{Event, Why};

/// What happened, as the scope sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Raised {
    /// A question or a blocked report.
    Asked,
    /// A done report.
    Done,
    /// An ask passed up to the assistant, or to the user.
    Escalated,
    /// Blocked too long, CI failing again, a budget used up, an end
    /// without done.
    Stuck,
}

/// Where an event comes from, as far as the scope goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// `None` for what is about no task, e.g. a PR no task has.
    pub level: Option<NotifyLevel>,
    /// The task's or review's slug.
    pub slug: Option<String>,
    /// Whether its own asks and done tell the user: [`NotifyFlags::resolved`]
    /// (a review: asked for by the user).
    ///
    /// [`NotifyFlags::resolved`]: crate::db::tasks::NotifyFlags::resolved
    pub notify: bool,
    /// The web address of its PR, where known: the open one last updated.
    pub pr: Option<String>,
}

impl Origin {
    pub fn task(app: &App, task: &TaskRecord) -> Result<Origin> {
        let flags = app.db.task_notify_flags(&task.id)?;
        Ok(Origin {
            level: Some(super::level(crate::tasks::role(app, task))),
            slug: Some(task.slug.clone()),
            notify: flags.resolved(),
            pr: task_pr(app, &task.id)?,
        })
    }

    pub fn review(_app: &App, review: &ReviewRecord) -> Result<Origin> {
        Ok(Origin {
            level: Some(NotifyLevel::Review),
            slug: Some(review.slug.clone()),
            notify: review.requested_by.is_none(),
            pr: None,
        })
    }

    /// About no task: only what tells at any depth tells.
    #[cfg(test)]
    pub fn nobody() -> Origin {
        Origin {
            level: None,
            slug: None,
            notify: false,
            pr: None,
        }
    }
}

/// The PR of task `id` a notification links to: its open one updated
/// last, as plete last saw them.
fn task_pr(app: &App, id: &str) -> Result<Option<String>> {
    Ok(app
        .db
        .list_task_prs(id)?
        .into_iter()
        .filter(|pr| pr.state == "OPEN")
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|pr| pr.url))
}

/// What the scope decides of one event, and why, for the log of what was
/// not pushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub push: bool,
    pub reason: &'static str,
}

/// Whether `raised`, from `origin`, tells the user, and why.
pub fn decide(origin: &Origin, raised: Raised) -> Decision {
    let (push, reason) = match (raised, origin.notify) {
        (Raised::Escalated, _) => (true, "escalated to you"),
        (Raised::Stuck, _) => (true, "stuck"),
        (Raised::Asked | Raised::Done, true) => (true, "notify is on for the task"),
        (Raised::Asked, false) => (false, "an ask from a task whose notify is off"),
        (Raised::Done, false) => (false, "the done of a task whose notify is off"),
    };
    Decision { push, reason }
}

/// Whether `raised`, from `origin`, tells the user.
pub fn wanted(origin: &Origin, raised: Raised) -> bool {
    decide(origin, raised).push
}

/// How far a review has got, for [`review_wanted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Started, or queued for a slot: nothing for the user to do yet.
    Started,
    /// Its command ended well: the review is ready for the user.
    Ready,
    /// Its command failed.
    Failed,
}

/// Whether a review's own notification, at `stage`, tells the user: what
/// needs the user does (a review that is ready, or has failed), not that it
/// started.
pub fn review_wanted(stage: Stage) -> Decision {
    match stage {
        Stage::Started => Decision {
            push: false,
            reason: "a review started or queued; kept for your brief",
        },
        Stage::Ready => Decision {
            push: true,
            reason: "a review that needs you",
        },
        Stage::Failed => Decision {
            push: true,
            reason: "a review that failed",
        },
    }
}

/// Where a GitHub event ended up, for [`watch_wanted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routed {
    /// A `[[assistant.rules]]` rule says `notify`, or what it was handed to
    /// could not be reached: the one way a raw GitHub event tells the user.
    Notify,
    /// Handed to the assistant, a task or a review, or kept for the brief.
    Handled,
    /// Dropped by an `action = "ignore"` rule.
    Ignored,
}

/// Whether a GitHub event (CI failing, a mention, anything else raw), routed
/// as `routed`, tells the user. GitHub tells them already: only a rule of
/// theirs, or an agent that cannot be told, does.
pub fn watch_wanted(routed: Routed) -> Decision {
    match routed {
        Routed::Notify => Decision {
            push: true,
            reason: "routed to notify",
        },
        Routed::Handled => Decision {
            push: false,
            reason: "a GitHub event handled by the assistant or a task; GitHub tells you already",
        },
        Routed::Ignored => Decision {
            push: false,
            reason: "dropped by an action = \"ignore\" rule",
        },
    }
}

/// Tell the user of `event` as `decision` says; an event it holds back is
/// kept for `plete brief`.
pub fn tell(app: &App, decision: Decision, event: Event) {
    match decision.push || forced(app, &event) {
        true => super::event(app, event),
        false => suppress(app, &event, decision.reason),
    }
}

/// A line of `suppressed.jsonl`: an event that was not pushed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suppressed {
    /// Increases with each line: what `plete brief` marks read up to.
    pub id: i64,
    /// Unix seconds.
    pub at: i64,
    pub reason: String,
    pub event: Event,
}

/// `$PLETE_HOME/run/notify/suppressed.jsonl`.
pub fn suppressed_path(home: &Path) -> PathBuf {
    super::dir(home).join("suppressed.jsonl")
}

/// The most the log keeps; the oldest half goes when it is passed.
const SUPPRESSED_KEEP: usize = 500;

/// Keep `event`, which was not pushed, for `plete brief`. Best effort: a
/// failure is a word on stderr, not an error.
pub fn suppress(app: &App, event: &Event, reason: &str) {
    suppress_in(&app.home, event, reason)
}

/// [`suppress`], for a caller with only plete's home.
pub fn suppress_in(home: &Path, event: &Event, reason: &str) {
    if let Err(e) = append_suppressed(home, event, reason, now_secs()) {
        eprintln!("plete: warning: could not keep a held-back notification for the brief: {e:#}");
    }
}

fn append_suppressed(home: &Path, event: &Event, reason: &str, now: i64) -> Result<()> {
    super::make_dir(home)?;
    let path = suppressed_path(home);
    let mut file = super::open_owned(
        &path,
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .append(true),
    )?;
    file.lock().context("lock the suppressed log")?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok();
    let lines: Vec<&str> = text.lines().collect();
    let last = lines
        .iter()
        .rev()
        .find_map(|l| serde_json::from_str::<Suppressed>(l).ok())
        .map_or(0, |s| s.id);
    let mut line = serde_json::to_string(&Suppressed {
        id: last + 1,
        at: now,
        reason: reason.to_string(),
        event: Event {
            at: Some(event.at.unwrap_or(now)),
            ..event.clone()
        },
    })?;
    line.push('\n');
    file.write_all(line.as_bytes())
        .context("write the suppressed log")?;
    if lines.len() >= SUPPRESSED_KEEP * 2 {
        // Cut back: the newest half, with the one just written, in place.
        let kept: Vec<&str> = lines[lines.len() - SUPPRESSED_KEEP..].to_vec();
        let mut cut = kept.join("\n");
        cut.push('\n');
        cut.push_str(&line);
        // In place, under the lock, so a writer waiting on it is not left
        // holding a file that was replaced.
        file.set_len(0).context("cut the suppressed log")?;
        file.write_all(cut.as_bytes())
            .context("cut the suppressed log")?;
    }
    Ok(())
}

/// What was held back after line `cursor`, oldest first; a line that is not
/// one is skipped.
pub fn suppressed_since(home: &Path, cursor: i64) -> Vec<Suppressed> {
    let Ok(text) = std::fs::read_to_string(suppressed_path(home)) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Suppressed>(l).ok())
        .filter(|s| s.id > cursor)
        .collect()
}

/// What [`raise`] is told of.
pub struct Raise {
    pub raised: Raised,
    /// `[[notify.rules]] kind`: `question`, `blocked`, `done`, `stuck`.
    pub kind: &'static str,
    /// What it is about: one is sent per `(why, ref)`.
    pub reference: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub link: Option<Link>,
}

/// The `Why` of `raised`.
fn why(raised: Raised) -> Why {
    match raised {
        Raised::Asked | Raised::Escalated => Why::NeedsUser,
        Raised::Done => Why::Finished,
        Raised::Stuck => Why::Stuck,
    }
}

/// The notification `raise` from `origin` makes, if `[notify] events` is
/// on and the scope wants it.
pub fn event_for(app: &App, origin: &Origin, raise: Raise) -> Option<Event> {
    if !app.config.notify.events() {
        return None;
    }
    let decision = decide(origin, raise.raised);
    let event = Event {
        why: why(raise.raised),
        kind: raise.kind.to_string(),
        level: origin.level,
        task: origin.slug.clone(),
        reference: raise.reference,
        title: raise.title,
        subtitle: raise.subtitle,
        body: raise.body,
        link: raise.link.as_ref().map(link::link_for),
        pr: origin.pr.clone(),
        ..Event::default()
    };
    match decision.push || forced(app, &event) {
        true => Some(event),
        false => {
            suppress(app, &event, decision.reason);
            None
        }
    }
}

/// Whether a `[[notify.rules]]` rule of the user's says `action = "notify"`
/// for `event`: it wins over the scope's holding it back.
fn forced(app: &App, event: &Event) -> bool {
    super::route::rule_action(&app.config.notify.rules, event) == Some(NotifyAction::Notify)
}

/// Tell the user of `raise` from `origin`, as [`event_for`] decides.
pub fn raise(app: &App, origin: &Origin, raise: Raise) {
    if let Some(event) = event_for(app, origin, raise) {
        super::event(app, event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tasks::NotifyFlags;

    fn origin(notify: bool) -> Origin {
        Origin {
            level: Some(NotifyLevel::Task),
            slug: Some("t".into()),
            notify,
            pr: None,
        }
    }

    /// What a task's `notify` resolves to, as `Origin::task` reads it.
    fn resolved(started_by: &str, quiet: bool, notify: Option<bool>) -> bool {
        NotifyFlags {
            started_by: Some(started_by.into()),
            quiet,
            notify,
        }
        .resolved()
    }

    const ALL: [Raised; 4] = [
        Raised::Asked,
        Raised::Done,
        Raised::Escalated,
        Raised::Stuck,
    ];

    #[test]
    fn an_assistant_started_done_does_not_push_and_a_user_started_one_does() {
        let assistant_started = origin(resolved("assistant-id", false, None));
        assert!(!wanted(&assistant_started, Raised::Done));
        let user_started = origin(resolved("user", false, None));
        assert!(wanted(&user_started, Raised::Done));
        assert_eq!(
            decide(&assistant_started, Raised::Done).reason,
            "the done of a task whose notify is off"
        );
    }

    #[test]
    fn an_escalated_question_pushes_whatever_the_task_says() {
        for notify in [true, false] {
            let d = decide(&origin(notify), Raised::Escalated);
            assert!(d.push, "{notify}");
        }
    }

    #[test]
    fn a_question_not_escalated_pushes_only_with_notify_on() {
        // Not escalated, an ask from an assistant-started task with notify off.
        assert!(!wanted(&origin(resolved("t0", false, None)), Raised::Asked));
        assert!(wanted(
            &origin(resolved("t0", false, Some(true))),
            Raised::Asked
        ));
        // Sign-offs and blocked ask as a question does: one `Raised`.
    }

    #[test]
    fn stuck_and_budget_paused_always_push() {
        for notify in [true, false] {
            assert!(wanted(&origin(notify), Raised::Stuck));
        }
        assert!(wanted(&Origin::nobody(), Raised::Stuck));
    }

    #[test]
    fn a_waiting_prompt_follows_notify() {
        // A permission prompt is an ask (`kind = "waiting"`).
        assert!(!wanted(&origin(false), Raised::Asked));
        assert!(wanted(&origin(true), Raised::Asked));
    }

    #[test]
    fn a_legacy_quiet_task_is_off_and_a_top_level_one_is_no_longer_on() {
        assert!(!resolved("user", true, None));
        assert!(!resolved("assistant-id", true, None));
        // Directly under the assistant, made by it: off unless set.
        assert!(!resolved("assistant-id", false, None));
        assert!(resolved("assistant-id", false, Some(true)));
        assert!(!resolved("user", false, Some(false)));
        // What nobody has a task for tells only what is stuck or escalated.
        for r in ALL {
            assert_eq!(
                wanted(&Origin::nobody(), r),
                matches!(r, Raised::Escalated | Raised::Stuck)
            );
        }
    }

    #[test]
    fn a_review_that_needs_the_user_pushes_and_a_start_does_not() {
        assert!(!review_wanted(Stage::Started).push);
        assert!(review_wanted(Stage::Ready).push);
        assert!(review_wanted(Stage::Failed).push);
    }

    #[test]
    fn a_github_event_pushes_only_when_a_rule_routes_it_to_notify() {
        // CI failing, a mention, anything raw: handled, or dropped, is not pushed.
        assert!(watch_wanted(Routed::Notify).push);
        assert!(!watch_wanted(Routed::Handled).push);
        assert!(!watch_wanted(Routed::Ignored).push);
        assert_ne!(
            watch_wanted(Routed::Handled).reason,
            watch_wanted(Routed::Ignored).reason
        );
    }

    #[test]
    fn the_suppressed_log_appends_reads_back_and_skips_bad_lines() {
        let home = tempfile::tempdir().unwrap();
        let event = |title: &str| Event {
            kind: "ci_failed".into(),
            title: title.into(),
            ..Event::default()
        };
        assert!(suppressed_since(home.path(), 0).is_empty());
        append_suppressed(home.path(), &event("one"), "why one", 10).unwrap();
        // A line that is not one, between.
        let path = suppressed_path(home.path());
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("not json\n");
        std::fs::write(&path, text).unwrap();
        append_suppressed(home.path(), &event("two"), "why two", 11).unwrap();
        let all = suppressed_since(home.path(), 0);
        assert_eq!(
            all.iter()
                .map(|s| (s.id, s.reason.as_str()))
                .collect::<Vec<_>>(),
            [(1, "why one"), (2, "why two")]
        );
        assert_eq!(all[1].event.title, "two");
        assert_eq!(all[1].at, 11);
        assert_eq!(suppressed_since(home.path(), 1).len(), 1);
        assert!(suppressed_since(home.path(), 2).is_empty());
    }

    #[test]
    fn the_suppressed_log_is_cut_back_once_it_is_long() {
        let home = tempfile::tempdir().unwrap();
        let event = Event::default();
        for i in 0..(SUPPRESSED_KEEP * 2 + 5) {
            append_suppressed(home.path(), &event, "r", i as i64).unwrap();
        }
        let all = suppressed_since(home.path(), 0);
        assert!(all.len() <= SUPPRESSED_KEEP * 2, "{}", all.len());
        // The newest is kept, and ids still grow.
        assert_eq!(all.last().unwrap().id, (SUPPRESSED_KEEP * 2 + 5) as i64);
        assert!(all.windows(2).all(|w| w[0].id < w[1].id));
    }
}
