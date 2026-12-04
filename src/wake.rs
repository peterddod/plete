//! Keeping the wake channel working ([`crate::waiter`]). A watcher can only
//! start in its session's own start-up hook, so a session without one that
//! works (it never had one, its watcher died, or its posts were refused
//! three times) gets one by being resumed: its agent ended and started
//! again in the same place, resuming the session with today's settings.
//!
//! [`sweep_wake`] looks at every live session, from `plete watch`'s poll
//! with leave to repair, and from `plete doctor wake` without. A session is
//! only resumed when it is idle, has no draft and nobody has typed in its
//! window for a while, and at most once a day.
//!
//! Also here, for standing agents, from the same poll: [`sweep_timers`] wakes
//! an idle task whose `wake` interval has passed, with a `wake:` message, and
//! [`sweep_rotations`] ends a session that has run its profile's `rotate`
//! turns or hours and starts a fresh one. Neither is the wake channel
//! repair above, and `plete doctor wake` shows only that.

use anyhow::Result;

use crate::agent::AgentSpec;
use crate::assistant;
use crate::commands::task::{end_and_resume, end_and_start_fresh, warn_all};
use crate::context::App;
use crate::db::tasks::{Role, TaskRecord, TaskState};
use crate::manager::run;
use crate::messages::{self, Agent, Sender, TmuxAgent};
use crate::permissions;
use crate::render::{Class, Meta};
use crate::runtime::{self, Admission};
use crate::status::{self, SessionStatus, State};
use crate::tasks;
use crate::tmux;
use crate::waiter::{self, RepairWhy, Repaired, WakeState};

/// A session is resumed once per this many seconds at most, whatever the
/// reason.
pub const REPAIR_EVERY_SECS: i64 = 86_400;
/// A session is resumed only after it has sat idle, and nobody has typed in
/// its window, this long.
pub const QUIET_SECS: i64 = 120;

/// One live session's wake channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRow {
    /// The task's slug.
    pub slug: String,
    pub session: String,
    pub state: WakeState,
    /// The last time it was resumed for a watcher.
    pub repaired: Option<Repaired>,
    /// Why it is due a resume, if it is.
    pub due: Option<RepairWhy>,
    /// Whether it may be resumed now. Asked only of one that is due.
    pub ready: bool,
}

/// A session whose agent is running.
struct Live {
    task: TaskRecord,
    session: String,
    /// The assistant's session, with the window it runs in.
    assistant: Option<assistant::Session>,
}

/// Why the session is due a resume at `now`, if it is: `auto` is
/// `[harness] wake_repair`, `hook` whether its harness has a wake hook, and
/// `repaired` the last time it was resumed.
pub fn repair_due(
    auto: bool,
    hook: bool,
    state: &WakeState,
    repaired: Option<&Repaired>,
    now: i64,
) -> Option<RepairWhy> {
    if !(auto && hook) || repaired.is_some_and(|r| now - r.at < REPAIR_EVERY_SECS) {
        return None;
    }
    match state {
        WakeState::Unwatched => Some(RepairWhy::Unwatched),
        WakeState::Off {
            repair_due: true, ..
        } => Some(RepairWhy::Refused),
        WakeState::Off { .. } | WakeState::Watched => None,
    }
}

/// Whether a session may be resumed at `now`: idle for [`QUIET_SECS`] by its
/// status, not held, with no draft in its prompt, and no client showing its
/// window has had input for [`QUIET_SECS`]. `typed` is when the latest did.
pub fn ready(
    status: Option<&SessionStatus>,
    held: bool,
    draft: bool,
    typed: Option<i64>,
    now: i64,
) -> bool {
    status.is_some_and(|s| s.state == State::Idle && now - s.at >= QUIET_SECS)
        && !held
        && !draft
        && typed.is_none_or(|at| now - at >= QUIET_SECS)
}

/// Every live session's wake channel, and, with `repair`, each one that is
/// due and ready resumed. A session that fails to resume is warned of; the
/// others go on.
pub fn sweep_wake(app: &App, now: i64, repair: bool) -> Result<Vec<WakeRow>> {
    let hook = AgentSpec::from_config(&app.config).is_ok_and(|s| s.harness.wake_hook());
    let mut rows = Vec::new();
    for live in live_sessions(app)? {
        let mut row = row_of(app, &live, hook, now);
        if let Some(why) = row.due {
            row.ready = is_ready(app, &live, now);
            if repair && row.ready {
                match resume(app, &live, why, now) {
                    Ok(()) => {
                        row.repaired = Some(Repaired { at: now, why });
                        row.due = None;
                    }
                    Err(e) => eprintln!("plete: warning: could not resume {}: {e:#}", row.slug),
                }
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

/// [`sweep_wake`] for the one session a hook runs for, `session` of the task
/// in `task_dir`: whether it is due a resume. Reads files only; a hook never
/// resumes, as it runs under the process a resume would end.
pub fn sweep_own(app: &App, task_dir: &std::path::Path, session: &str, now: i64) -> bool {
    let hook = AgentSpec::from_config(&app.config).is_ok_and(|s| s.harness.wake_hook());
    let state = waiter::wake_state(task_dir, session, now);
    let repaired = waiter::read_repaired(task_dir, session);
    repair_due(
        app.config.wake_repair(),
        hook,
        &state,
        repaired.as_ref(),
        now,
    )
    .is_some()
}

fn row_of(app: &App, live: &Live, hook: bool, now: i64) -> WakeRow {
    let dir = tasks::task_dir(app, &live.task);
    let state = waiter::wake_state(&dir, &live.session, now);
    let repaired = waiter::read_repaired(&dir, &live.session);
    WakeRow {
        slug: live.task.slug.clone(),
        session: live.session.clone(),
        due: repair_due(
            app.config.wake_repair(),
            hook,
            &state,
            repaired.as_ref(),
            now,
        ),
        state,
        repaired,
        ready: false,
    }
}

/// The tasks whose agents run in their tmux sessions, and the assistant's
/// running sessions. Not archived tasks, nor reviews.
fn live_sessions(app: &App) -> Result<Vec<Live>> {
    let mut live = Vec::new();
    if !tmux::available() {
        return Ok(live);
    }
    let sessions = tmux::list_sessions();
    for task in app.db.list_tasks(Some(TaskState::Active))? {
        if !tmux::agent_alive(&runtime::session_name_in(&sessions, &task)) {
            continue;
        }
        let dir = tasks::task_dir(app, &task);
        if let Some(current) = status::current_status(&dir) {
            live.push(Live {
                task,
                session: current.session_id,
                assistant: None,
            });
        }
    }
    if let Some(task) = app.db.get_assistant_task()? {
        for session in assistant::sessions(app, &task)?
            .into_iter()
            .filter(assistant::Session::running)
        {
            live.push(Live {
                task: task.clone(),
                session: session.id.clone(),
                assistant: Some(session),
            });
        }
    }
    Ok(live)
}

/// [`ready`] for `live`, asking tmux and the index. What cannot be read
/// counts against it.
fn is_ready(app: &App, live: &Live, now: i64) -> bool {
    let Ok(spec) = AgentSpec::from_config(&app.config) else {
        return false;
    };
    let dir = tasks::task_dir(app, &live.task);
    let Ok(held) = run::hold(app, &live.task).map(|h| h.is_some()) else {
        return false;
    };
    let status = status::read_status(&dir, &live.session);
    let (pane, clients) = match &live.assistant {
        Some(session) => {
            let Some(window) = session.window.as_deref() else {
                return false;
            };
            (
                tmux::capture_window_styled(window),
                tmux::client_activity(&assistant::tmux_session(), Some(window)),
            )
        }
        None => {
            let name = runtime::session_name(&live.task);
            (
                tmux::capture_styled(&name),
                tmux::client_activity(&name, None),
            )
        }
    };
    let (Ok(pane), Some(clients)) = (pane, clients) else {
        return false;
    };
    ready(
        status.as_ref(),
        held,
        spec.harness.has_draft(&pane),
        clients.into_iter().max(),
        now,
    )
}

/// End the session's agent and resume the session in the same place, with
/// today's settings, and say so in the assistant's log.
fn resume(app: &App, live: &Live, why: RepairWhy, now: i64) -> Result<()> {
    let dir = tasks::task_dir(app, &live.task);
    waiter::record_repair(&dir, &live.session, why, now)?;
    match &live.assistant {
        Some(session) => {
            assistant::end(session)?;
            let opened = assistant::open(app, &live.task, assistant::Open::Session(&live.session))?;
            warn_all(&opened.warnings);
        }
        None => {
            let running = end_and_resume(app, &live.task, &live.session, Admission::Bypass)?;
            warn_all(&running.warnings);
        }
    }
    let reason = match why {
        RepairWhy::Unwatched => "unwatched",
        RepairWhy::Refused => "refused 3 times",
    };
    let action = format!(
        "resumed session {} of task {} to restart its wake channel ({reason})",
        live.session, live.task.slug
    );
    if let Err(e) = permissions::log_wake(&app.home, &action, permissions::Outcome::Done) {
        eprintln!("plete: warning: {e:#}");
    }
    if let Err(e) = note_in_digest(app, &action) {
        eprintln!("plete: warning: could not note the repair for the assistant: {e:#}");
    }
    Ok(())
}

/// What `plete watch` sends an idle task whose `wake` interval has passed.
pub const WAKE_TEXT: &str = "wake: check your queue";

/// What decides whether a task is woken now.
#[derive(Debug, Clone, Copy)]
pub struct TimerFacts {
    /// Its `wake` interval, in seconds.
    pub secs: i64,
    /// When it was last woken, and when its agent last did anything.
    pub last_wake_at: Option<i64>,
    pub last_activity: i64,
    /// Paused or stopped, itself or above it: over its budget is the same.
    pub held: bool,
    /// Its agent is running a turn, waiting on a prompt or starting. One
    /// that is idle, or not running (a message queues, or the start gate
    /// decides to start it), is not.
    pub busy: bool,
    /// A `wake:` message is still in its inbox.
    pub pending: bool,
    pub now: i64,
}

/// Whether to wake a task now: its interval has passed since it was last
/// woken or last active, and nothing stops it.
pub fn timer_due(f: &TimerFacts) -> bool {
    let since = f.last_wake_at.unwrap_or(0).max(f.last_activity);
    !f.held && !f.busy && !f.pending && f.now - since >= f.secs
}

/// Whether a `wake:` message sent by plete waits in the inbox of the task
/// in `dir`.
pub fn wake_pending(dir: &std::path::Path) -> bool {
    messages::Inbox::lock(dir)
        .and_then(|inbox| inbox.read())
        .is_ok_and(|queued| {
            queued
                .iter()
                .any(|q| q.from == Sender::Agent && q.message == WAKE_TEXT)
        })
}

/// Wake each active task whose timer is due ([`timer_due`]), by a message
/// through [`messages::deliver`]: typed in when its agent is idle, queued
/// for its next start when it is not running. The slugs woken. A task that
/// cannot be told is warned of and tried again next poll.
pub fn sweep_timers(app: &App, now: i64) -> Result<Vec<String>> {
    sweep_timers_with(app, now, tmux_agent)
}

/// A task's agent as [`messages::deliver`] reaches it.
type AgentOf = for<'t> fn(&'t App, &'t TaskRecord) -> Box<dyn Agent + 't>;

fn tmux_agent<'t>(app: &'t App, task: &'t TaskRecord) -> Box<dyn Agent + 't> {
    Box::new(TmuxAgent::new(app, task))
}

fn sweep_timers_with(app: &App, now: i64, agent_of: AgentOf) -> Result<Vec<String>> {
    let mut woken = Vec::new();
    for task in app.db.list_tasks(Some(TaskState::Active))? {
        let (Some(secs), last_wake_at) = app.db.wake(&task.id)? else {
            continue;
        };
        if task.kind != crate::db::tasks::TaskKind::Work {
            continue;
        }
        let dir = tasks::task_dir(app, &task);
        let agent = agent_of(app, &task);
        let activity = status::activity(agent.status(&dir).as_ref(), agent.alive());
        let facts = TimerFacts {
            secs,
            last_wake_at,
            last_activity: runtime::last_activity(app, &task),
            held: run::hold(app, &task)?.is_some(),
            busy: !matches!(
                activity,
                status::Activity::Idle { .. }
                    | status::Activity::NotStarted
                    | status::Activity::NotRunning
                    | status::Activity::Ended
            ),
            pending: wake_pending(&dir),
            now,
        };
        if !timer_due(&facts) {
            continue;
        }
        match messages::deliver(&dir, agent.as_ref(), WAKE_TEXT, Sender::Agent, None) {
            Ok(_) => {
                app.db.touch_wake(&task.id, now)?;
                woken.push(task.slug.clone());
            }
            Err(e) => eprintln!("plete: warning: could not wake task {}: {e:#}", task.slug),
        }
    }
    Ok(woken)
}

/// Why a task that may be due a rotation is left this poll.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RotationBlock {
    /// The start of a rotation has not reached its start hook.
    pub starting: bool,
    /// When the session's status was written, and when its agent was
    /// launched: a status from before the launch is the old agent's.
    pub status_at: Option<i64>,
    pub launched_at: Option<i64>,
    /// It was woken this poll, or a wake is waiting for it.
    pub woken: bool,
}

impl RotationBlock {
    pub fn any(&self) -> bool {
        self.starting
            || self.woken
            || matches!((self.status_at, self.launched_at), (Some(at), Some(l)) if at < l)
    }
}

/// True the first time it is asked of `slug` in this process: a warning
/// said every poll is said once.
fn told_unsupported(slug: &str) -> bool {
    static TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    match told.iter().any(|s| s == slug) {
        true => false,
        false => {
            told.push(slug.to_string());
            true
        }
    }
}

/// Whether a session that has ended `turns` turns and was made at `created`
/// has run `rotate`'s limit by `now`: the turns, or the hours, whichever is
/// reached first.
pub fn rotation_due(rotate: &crate::profiles::Rotate, turns: i64, created: i64, now: i64) -> bool {
    rotate.turns.is_some_and(|max| turns >= i64::from(max))
        || rotate
            .hours
            .is_some_and(|max| now - created >= i64::from(max) * 3600)
}

/// End each running task's session that has run its profile's `rotate` and
/// start a fresh one in the same task, told to read `notes/STATE.md`. Only
/// when the agent is idle, with no draft and nobody typing ([`ready`]), so
/// no turn is cut. The profile is read at each poll, so an edit applies to a
/// live task; a task whose profile is gone or has no `rotate` is left alone.
/// The slugs rotated.
pub fn sweep_rotations(app: &App, now: i64, woken: &[String]) -> Result<Vec<String>> {
    let mut rotated = Vec::new();
    for live in live_sessions(app)? {
        let task = &live.task;
        if live.assistant.is_some() || task.kind != crate::db::tasks::TaskKind::Work {
            continue;
        }
        let rotate = match crate::profiles::of_task(app, task) {
            Ok(Some(profile)) => profile.settings.rotate,
            Ok(None) => None,
            Err(e) => {
                eprintln!(
                    "plete: warning: could not read task {}'s profile: {e:#}",
                    task.slug
                );
                None
            }
        };
        let Some(rotate) = rotate else {
            continue;
        };
        let Some((turns, created)) = app.db.session_age(&live.session)? else {
            continue;
        };
        let dir = tasks::task_dir(app, task);
        let blocked = RotationBlock {
            // A rotation's start is not through its start hook yet.
            starting: tasks::rotated(&dir, now),
            status_at: status::read_status(&dir, &live.session).map(|s| s.at),
            launched_at: status::launched_at(&dir),
            // Woken this poll, or a wake still waiting: leave it to that.
            woken: woken.contains(&task.slug) || wake_pending(&dir),
        };
        if blocked.any()
            || !rotation_due(&rotate, turns, created, now)
            || !is_ready(app, &live, now)
        {
            continue;
        }
        // The fresh session is told by the start hook's context, which only
        // some harnesses take.
        if !AgentSpec::from_config(&app.config)
            .is_ok_and(|s| s.harness.session_context_output("").is_some())
        {
            if told_unsupported(&task.slug) {
                eprintln!(
                    "plete: warning: task {} is due a rotation, which this harness does not support",
                    task.slug
                );
            }
            continue;
        }
        match end_and_start_fresh(app, task, Admission::Bypass) {
            Ok(running) => {
                warn_all(&running.warnings);
                let action = format!(
                    "rotated task {}: ended session {} ({turns} turns) for a fresh one",
                    task.slug, live.session
                );
                if let Err(e) =
                    permissions::log_wake(&app.home, &action, permissions::Outcome::Done)
                {
                    eprintln!("plete: warning: {e:#}");
                }
                rotated.push(task.slug.clone());
            }
            Err(e) => eprintln!("plete: warning: could not rotate task {}: {e:#}", task.slug),
        }
    }
    Ok(rotated)
}

/// Queue `action` as a digest item for the assistant, if it is rendered
/// quietly: it rides the next post, which this neither types nor starts.
fn note_in_digest(app: &App, action: &str) -> Result<()> {
    if !app.config.quiet_for(Role::Assistant) {
        return Ok(());
    }
    let Some(task) = app.db.get_assistant_task()? else {
        return Ok(());
    };
    let meta = Meta::new(Class::Digest, "wake", "plete", action, None);
    messages::Inbox::lock(&tasks::task_dir(app, &task))?.push_meta(
        action,
        None,
        Sender::Agent,
        Some(meta),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(at: i64) -> SessionStatus {
        SessionStatus {
            session_id: "s".into(),
            state: State::Idle,
            detail: None,
            event: "Stop".into(),
            at,
            busy_since: None,
        }
    }

    fn off(refusals: u32, permanent: bool, repair_due: bool) -> WakeState {
        WakeState::Off {
            refusals,
            retry_at: 0,
            permanent,
            repair_due,
        }
    }

    fn done(at: i64) -> Option<Repaired> {
        Some(Repaired {
            at,
            why: RepairWhy::Unwatched,
        })
    }

    #[test]
    fn a_repair_is_due_for_an_unwatched_session_or_one_refused_three_times() {
        let due = |state, repaired: Option<Repaired>| {
            repair_due(true, true, &state, repaired.as_ref(), 100_000)
        };
        assert_eq!(due(WakeState::Unwatched, None), Some(RepairWhy::Unwatched));
        assert_eq!(due(off(3, false, true), None), Some(RepairWhy::Refused));
        assert_eq!(due(WakeState::Watched, None), None);
        // Backing off, or off for good, or already repaired: not yet.
        assert_eq!(due(off(1, false, false), None), None);
        assert_eq!(due(off(3, true, false), None), None);
        assert_eq!(due(off(3, false, false), None), None);
    }

    #[test]
    fn a_session_is_resumed_once_a_day_whatever_the_reason() {
        let due = |repaired_at| {
            repair_due(
                true,
                true,
                &WakeState::Unwatched,
                done(repaired_at).as_ref(),
                200_000,
            )
        };
        assert_eq!(due(200_000 - REPAIR_EVERY_SECS + 1), None);
        assert_eq!(due(200_000 - REPAIR_EVERY_SECS), Some(RepairWhy::Unwatched));
        assert_eq!(due(0), Some(RepairWhy::Unwatched));
        // Refused, a day after a repair for being unwatched: due again.
        let refused = repair_due(true, true, &off(3, false, true), done(0).as_ref(), 200_000);
        assert_eq!(refused, Some(RepairWhy::Refused));
        let soon = repair_due(
            true,
            true,
            &off(3, false, true),
            done(199_999).as_ref(),
            200_000,
        );
        assert_eq!(soon, None);
    }

    #[test]
    fn nothing_is_due_without_wake_repair_or_a_wake_hook() {
        let unwatched = WakeState::Unwatched;
        assert_eq!(repair_due(false, true, &unwatched, None, 5), None);
        assert_eq!(repair_due(true, false, &unwatched, None, 5), None);
        assert_eq!(
            repair_due(true, true, &unwatched, None, 5),
            Some(RepairWhy::Unwatched)
        );
    }

    #[test]
    fn a_session_is_ready_when_idle_undisturbed_and_not_held() {
        let now = 1_000;
        let ok = |status: Option<&SessionStatus>, held, draft, typed| {
            ready(status, held, draft, typed, now)
        };
        let status = idle(now - QUIET_SECS);
        assert!(ok(Some(&status), false, false, None));
        assert!(ok(Some(&status), false, false, Some(now - QUIET_SECS)));
        // Not idle long enough, or not idle, or no status.
        assert!(!ok(Some(&idle(now - QUIET_SECS + 1)), false, false, None));
        for state in [State::Running, State::Waiting, State::Ended] {
            let busy = SessionStatus {
                state,
                ..status.clone()
            };
            assert!(!ok(Some(&busy), false, false, None), "{state:?}");
        }
        assert!(!ok(None, false, false, None));
        // Held, a draft, or someone typing in the window.
        assert!(!ok(Some(&status), true, false, None));
        assert!(!ok(Some(&status), false, true, None));
        assert!(!ok(Some(&status), false, false, Some(now - QUIET_SECS + 1)));
    }

    fn assistant_app(config: &str) -> (tempfile::TempDir, App) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().canonicalize().unwrap();
        let app = App {
            config: toml::from_str(config).unwrap(),
            db: crate::db::Database::open(&crate::config::index_path(&path)).unwrap(),
            new_home: None,
            home: path,
        };
        assistant::ensure(&app).unwrap();
        (home, app)
    }

    fn assistant_queue(app: &App) -> Vec<messages::Queued> {
        let task = app.db.get_assistant_task().unwrap().unwrap();
        messages::Inbox::lock(&tasks::task_dir(app, &task))
            .unwrap()
            .read()
            .unwrap()
    }

    #[test]
    fn a_repair_is_noted_in_the_assistants_next_digest_and_nothing_is_typed() {
        let (_home, app) = assistant_app("");
        let action = "resumed session s of task fix-x to restart its wake channel (unwatched)";
        note_in_digest(&app, action).unwrap();
        let [item] = &assistant_queue(&app)[..] else {
            panic!("one item is queued");
        };
        assert_eq!((item.message.as_str(), item.to.as_deref()), (action, None));
        let meta = item.meta.as_ref().unwrap();
        assert_eq!(meta.class, Class::Digest);
        assert_eq!((meta.kind.as_str(), meta.from.as_str()), ("wake", "plete"));
        assert_eq!(meta.summary, action);
        assert_eq!(meta.r#ref, None);
        // It is held to ride the next post, not posted by itself.
        assert!(crate::render::held(&assistant_queue(&app), item.at, 900).is_some());
    }

    #[test]
    fn a_repair_is_not_noted_when_the_assistant_is_rendered_in_full() {
        let (_home, app) = assistant_app("[messages]\nrender = { assistant = \"full\" }\n");
        note_in_digest(&app, "resumed").unwrap();
        assert!(assistant_queue(&app).is_empty());
    }

    #[test]
    fn a_repair_is_not_noted_when_there_is_no_assistant() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().canonicalize().unwrap();
        let app = App {
            config: crate::config::Config::default(),
            db: crate::db::Database::open(&crate::config::index_path(&path)).unwrap(),
            new_home: None,
            home: path,
        };
        note_in_digest(&app, "resumed").unwrap();
        assert!(app.db.get_assistant_task().unwrap().is_none());
    }

    #[test]
    fn a_timer_is_due_when_the_interval_has_passed_since_a_wake_or_activity() {
        let base = TimerFacts {
            secs: 900,
            last_wake_at: None,
            last_activity: 0,
            held: false,
            busy: false,
            pending: false,
            now: 10_000,
        };
        assert!(timer_due(&base));
        // Counted from the later of the last wake and the last activity.
        let at = |wake: Option<i64>, active: i64| {
            timer_due(&TimerFacts {
                last_wake_at: wake,
                last_activity: active,
                ..base
            })
        };
        assert!(at(Some(9_100), 0));
        assert!(!at(Some(9_101), 0));
        assert!(!at(None, 9_101));
        assert!(at(Some(9_000), 9_100));
        assert!(!at(Some(9_101), 9_100));
        assert!(!at(Some(0), 9_500));
        // Held, busy or a wake waiting: never.
        for blocked in [
            TimerFacts { held: true, ..base },
            TimerFacts { busy: true, ..base },
            TimerFacts {
                pending: true,
                ..base
            },
        ] {
            assert!(!timer_due(&blocked), "{blocked:?}");
        }
    }

    /// An agent of files: alive when `alive` is in its directory, typed into
    /// `typed`, never started.
    struct FileAgent(std::path::PathBuf);

    impl Agent for FileAgent {
        fn alive(&self) -> bool {
            self.0.join("alive").exists()
        }
        fn has_hooks(&self) -> bool {
            true
        }
        fn type_in(&self, text: &str) -> Result<()> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.0.join("typed"))?;
            writeln!(file, "{text}")?;
            Ok(())
        }
        fn start(
            &self,
            _prompt: &str,
            _guard: Option<&run::StartGuard>,
        ) -> Result<crate::runtime::Started> {
            anyhow::bail!("a test starts nothing")
        }
        fn can_start(&self) -> bool {
            false
        }
    }

    fn file_agent<'t>(app: &'t App, task: &'t TaskRecord) -> Box<dyn Agent + 't> {
        Box::new(FileAgent(tasks::task_dir(app, task)))
    }

    /// A temp home with an active task `slug` (profile `watcher`), woken
    /// every 15 minutes, last active at 100, in its own directory.
    fn timer_lab(slug: &str) -> (tempfile::TempDir, App, std::path::PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("plete");
        std::fs::create_dir_all(&path).unwrap();
        let path = path.canonicalize().unwrap();
        let app = App {
            config: crate::config::load_or_create(&path).unwrap(),
            db: crate::db::Database::open(&crate::config::index_path(&path)).unwrap(),
            new_home: None,
            home: path,
        };
        let task = TaskRecord {
            id: format!("{slug}-id"),
            slug: slug.into(),
            name: slug.into(),
            project: None,
            kind: crate::db::tasks::TaskKind::Work,
            state: TaskState::Active,
            created_at: 0,
            last_activity: 100,
            parent_id: None,
            placement: crate::placement::Placement::Local,
            run_state: crate::db::tasks::RunState::Run,
            run_state_by: None,
            max_children: None,
        };
        app.db.insert_task(&task).unwrap();
        app.db.set_wake(&task.id, Some(900)).unwrap();
        let dir = tasks::task_dir(&app, &task);
        std::fs::create_dir_all(tasks::marker_dir(&dir)).unwrap();
        (home, app, dir)
    }

    fn set_status(dir: &std::path::Path, state: State, at: i64) {
        status::write_status(
            dir,
            &SessionStatus {
                session_id: "s".into(),
                state,
                detail: None,
                event: "Stop".into(),
                at,
                busy_since: None,
            },
        )
        .unwrap();
    }

    fn typed(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("typed"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn an_idle_task_is_woken_once_per_interval_and_never_stacked() {
        let (_home, app, dir) = timer_lab("watcher");
        std::fs::write(dir.join("alive"), "").unwrap();
        set_status(&dir, State::Idle, 150);
        // Its activity is the status file's, written just now.
        let t0 = runtime::last_activity(&app, &app.db.get_task("watcher-id").unwrap().unwrap());
        let sweep = |now| sweep_timers_with(&app, now, file_agent).unwrap();
        // Not yet: 900s after its last activity.
        assert!(sweep(t0 + 899).is_empty());
        assert_eq!(sweep(t0 + 900), ["watcher"]);
        assert_eq!(typed(&dir), [WAKE_TEXT]);
        assert_eq!(
            app.db.wake("watcher-id").unwrap(),
            (Some(900), Some(t0 + 900))
        );
        // Seconds later, or an interval short: nothing more.
        assert!(sweep(t0 + 901).is_empty());
        assert!(sweep(t0 + 1799).is_empty());
        assert_eq!(typed(&dir).len(), 1);
        // The next interval: once more.
        assert_eq!(sweep(t0 + 1800), ["watcher"]);
        assert_eq!(typed(&dir).len(), 2);
    }

    #[test]
    fn a_task_that_is_busy_held_or_not_set_is_not_woken() {
        let (_home, app, dir) = timer_lab("watcher");
        std::fs::write(dir.join("alive"), "").unwrap();
        let sweep = |now| sweep_timers_with(&app, now, file_agent).unwrap();
        // Long after the status files are written.
        let far = || crate::worktrees::now_secs() + 100_000;
        // Busy: running a turn, or waiting on the user.
        for state in [State::Running, State::Waiting] {
            set_status(&dir, state, 150);
            assert!(sweep(far()).is_empty(), "{state:?}");
        }
        set_status(&dir, State::Idle, 150);
        // Paused (and a budget's pause is the same row): held.
        app.db
            .set_run_state(
                "watcher-id",
                crate::db::tasks::RunState::Paused,
                Some(&crate::db::tasks::Setter::Budget),
            )
            .unwrap();
        assert!(sweep(far()).is_empty());
        app.db
            .set_run_state("watcher-id", crate::db::tasks::RunState::Run, None)
            .unwrap();
        // Archived, or no interval: not looked at.
        app.db.set_wake("watcher-id", None).unwrap();
        assert!(sweep(far()).is_empty());
        app.db.set_wake("watcher-id", Some(900)).unwrap();
        app.db
            .set_task_state("watcher-id", TaskState::Archived)
            .unwrap();
        assert!(sweep(far()).is_empty());
        app.db
            .set_task_state("watcher-id", TaskState::Active)
            .unwrap();
        assert!(typed(&dir).is_empty());
        assert_eq!(sweep(far()), ["watcher"]);
    }

    /// Over its budget, a task with the mode on is held (a pause), and one
    /// with the mode off is not: it wakes freely.
    #[test]
    fn budget_off_wakes_a_task_over_its_budget() {
        let (_home, app, dir) = timer_lab("watcher");
        std::fs::write(dir.join("alive"), "").unwrap();
        set_status(&dir, State::Idle, 150);
        app.db.set_budget_max("watcher-id", Some(10), None).unwrap();
        app.db.charge("watcher-id", 500, 0).unwrap();
        app.db.set_budget_mode("watcher-id", Some("off")).unwrap();
        let far = crate::worktrees::now_secs() + 100_000;
        assert_eq!(
            sweep_timers_with(&app, far, file_agent).unwrap(),
            ["watcher"]
        );
        // On, the budget paused it.
        app.db.set_budget_mode("watcher-id", Some("on")).unwrap();
        app.db
            .set_run_state(
                "watcher-id",
                crate::db::tasks::RunState::Paused,
                Some(&crate::db::tasks::Setter::Budget),
            )
            .unwrap();
        assert!(sweep_timers_with(&app, far + 100_000, file_agent)
            .unwrap()
            .is_empty());
    }

    /// An agent that is not running is not started: the message waits in its
    /// inbox for its next start, and a second is not queued behind it.
    #[test]
    fn a_task_that_is_not_running_is_queued_for_once_and_not_started() {
        let (_home, app, dir) = timer_lab("watcher");
        let sweep = |now| sweep_timers_with(&app, now, file_agent).unwrap();
        assert_eq!(sweep(100_000), ["watcher"]);
        assert!(typed(&dir).is_empty());
        assert!(wake_pending(&dir));
        let queued = messages::Inbox::lock(&dir).unwrap().read().unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].message, WAKE_TEXT);
        // An interval later it is still waiting: nothing stacks.
        assert!(sweep(200_000).is_empty());
        assert_eq!(
            messages::Inbox::lock(&dir).unwrap().read().unwrap().len(),
            1
        );
        // Read (taken from the inbox), and an interval on: woken again.
        std::fs::write(messages::inbox_path(&dir), "").unwrap();
        assert!(!wake_pending(&dir));
        assert_eq!(sweep(300_000), ["watcher"]);
    }

    #[test]
    fn a_rotation_waits_for_its_start_and_for_a_wake() {
        let free = RotationBlock::default();
        assert!(!free.any());
        assert!(RotationBlock {
            starting: true,
            ..free
        }
        .any());
        assert!(RotationBlock {
            woken: true,
            ..free
        }
        .any());
        // A status older than the launch is the old agent's.
        let at = |status, launch| RotationBlock {
            status_at: status,
            launched_at: launch,
            ..free
        };
        assert!(at(Some(99), Some(100)).any());
        assert!(!at(Some(100), Some(100)).any());
        assert!(!at(Some(99), None).any());
        assert!(!at(None, Some(100)).any());
    }

    #[test]
    fn the_unsupported_warning_is_told_once_per_task() {
        assert!(told_unsupported("unsupported-a"));
        assert!(!told_unsupported("unsupported-a"));
        assert!(told_unsupported("unsupported-b"));
    }

    #[test]
    fn rotation_is_due_by_turns_or_hours_whichever_comes_first() {
        use crate::profiles::Rotate;
        let both = Rotate {
            turns: Some(200),
            hours: Some(6),
        };
        let created = 1_000;
        let due =
            |r: &Rotate, turns, hours: i64| rotation_due(r, turns, created, created + hours * 3600);
        assert!(!due(&both, 199, 5));
        assert!(due(&both, 200, 0));
        assert!(due(&both, 0, 6));
        assert!(due(&both, 500, 9));
        let turns = Rotate {
            turns: Some(3),
            hours: None,
        };
        assert!(!due(&turns, 2, 1000));
        assert!(due(&turns, 3, 0));
        let hours = Rotate {
            turns: None,
            hours: Some(1),
        };
        assert!(!due(&hours, 10_000, 0));
        assert!(due(&hours, 0, 1));
        // The hour is to the second.
        assert!(!rotation_due(&hours, 0, created, created + 3599));
    }
}
