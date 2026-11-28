//! Tasks held for a warm-up build: the detached build, starting what waits on
//! it when it ends, and reaping a build that died.
//!
//! A hold is a `task_warmup` row, not a queued start: it takes no `max_live`
//! slot, and with no agent running nothing charges the task's time. What
//! ends one queues the task's start, which `run::drain` makes (and counts
//! toward `max_live` then, as any start).

use std::fs::OpenOptions;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

use super::config::Config;
use super::gate::{self, Decision, Ready};
use super::root;
use crate::context::App;
use crate::db::tasks::TaskRecord;
use crate::manager::run;
use crate::messages::{Inbox, Sender};
use crate::reports::{self, StatusEvent};
use crate::tasks;
use crate::worktrees::now_secs;

/// Where the detached builds log, under the `warmup` directory.
const LOG_FILE: &str = "build.log";

/// What a build came to, for the tasks that waited on it.
pub enum Outcome<'a> {
    /// A fresh base: forked, or its summary, as `cfg` and the harness say.
    Built {
        cfg: &'a Config,
        can_fork: bool,
        ready: Ready,
    },
    Failed(String),
}

/// How long past a build's own `timeout` a hold is kept: time to wait for a
/// build slot, and to be found, before it is given up on as failed (a build
/// whose pid was reused by another process is never seen to end).
fn slack(timeout: u64) -> i64 {
    (timeout * 2 + 300) as i64
}

/// Hold `task`'s start for the warm-up of `profile` for `scope`: a build is
/// launched unless one runs for the key (tasks held on one that died follow
/// the new one), and its brief waits in its inbox, put there last so that a
/// failure leaves nothing queued twice.
pub fn hold(
    app: &App,
    task: &TaskRecord,
    profile: &str,
    scope: &str,
    cfg: &Config,
    prompt: &str,
) -> Result<()> {
    if let Some(why) = crate::runtime::first_prompt_refusal(app, task) {
        anyhow::bail!("{why}");
    }
    // Its inbox, then the start lock, as a queued start takes them. Held to
    // the end, so a build that is over at once finds the brief in place.
    let inbox = Inbox::lock(&tasks::task_dir(app, task))?;
    let _turn = run::start_lock(app)?;
    let recorded = app.db.warmup_build_pid(profile, scope)?;
    let pid = match recorded {
        Some(pid) if crate::review::process_alive(pid as u32) => pid,
        _ => {
            let new = i64::from(spawn(app, profile, scope)?);
            if let Some(old) = recorded {
                app.db.repoint_warmup(profile, scope, old, new)?;
            }
            new
        }
    };
    let due = now_secs() + slack(cfg.timeout.secs());
    app.db.hold_warmup(&task.id, profile, scope, pid, due)?;
    if let Err(e) = inbox.push_to(prompt, None, Sender::Agent) {
        app.db.release_warmup(&task.id, None)?;
        return Err(e);
    }
    Ok(())
}

/// `nohup plete warmup build <profile> <scope>`, in its own process group
/// and logging to `warmup/build.log`, as the watch is launched.
fn spawn(app: &App, profile: &str, scope: &str) -> Result<u32> {
    let dir = root(&app.home);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let log = dir.join(LOG_FILE);
    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .with_context(|| format!("open {}", log.display()))?;
    let exe = crate::paths::plete_exe()?;
    let mut cmd = Command::new("nohup");
    cmd.arg(exe)
        .args(["warmup", "build", profile, scope])
        .current_dir(&app.home)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    crate::env::set_home(&mut cmd, &app.home, app.new_home.as_deref());
    crate::env::remove_both(&mut cmd, crate::permissions::ASSISTANT_ENV);
    crate::env::remove_both(&mut cmd, crate::tasks::TASK_ID_ENV);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd.spawn().context("start plete warmup build")?;
    Ok(child.id())
}

/// Say that `task` starts cold, and why: on its row, to the user, and in a
/// report to its parent. `failed` when a warm-up it needed failed, else it
/// was skipped.
pub fn cold(app: &App, task: &TaskRecord, profile: &str, scope: &str, why: &str, failed: bool) {
    let note = format!("{} {why}", lead(failed));
    if let Err(e) = app.db.note_warmup(&task.id, profile, scope, &note) {
        eprintln!("plete: could not note task {}'s warm-up: {e:#}", task.slug);
    }
    tell(app, task, &note);
}

fn lead(failed: bool) -> &'static str {
    match failed {
        true => "warmup failed:",
        false => "warm-up skipped:",
    }
}

fn tell(app: &App, task: &TaskRecord, note: &str) {
    eprintln!("plete: warning: task {} starts cold: {note}", task.slug);
    let body = format!("{note}; the agent started cold");
    if let Err(e) = reports::auto_status(app, task, StatusEvent::Warmup, &body, now_secs(), 0) {
        eprintln!(
            "plete: could not report task {}'s warm-up: {e:#}",
            task.slug
        );
    }
}

/// Which of the tasks held on a key a finisher releases.
#[derive(Debug, Default, Clone, Copy)]
pub struct Who {
    /// Only those on this build.
    pub pid: Option<i64>,
    /// Only those whose deadline is before this time.
    pub overdue_at: Option<i64>,
}

/// The build of `profile` for `scope` ended with `outcome`: set up and queue
/// the start of every task held on it that `who` names (a fork, or cold, with
/// a warning if it failed), for `run::drain` to make, and end its hold. Each
/// task is set up first and released last, so a drain never admits it before
/// it is ready; and released by one caller only, so the build and a reaper
/// may both come.
pub fn finish(app: &App, profile: &str, scope: &str, who: Who, outcome: &Outcome) -> Result<()> {
    let (decision, failed) = match outcome {
        Outcome::Built {
            cfg,
            can_fork,
            ready,
        } => (gate::ready_for(cfg, *can_fork, ready), false),
        Outcome::Failed(why) => (Decision::Cold(why.clone()), true),
    };
    let note = match &decision {
        Decision::Cold(why) => Some(format!("{} {why}", lead(failed))),
        _ => None,
    };
    // Until the list is empty under the start lock: a task that joined the
    // build meanwhile (holds are added under it) is seen, and one that comes
    // after finds no hold and builds (finds fresh) again.
    loop {
        let waiting = {
            let _turn = run::start_lock(app)?;
            app.db
                .warmup_waiters(profile, scope, who.pid, who.overdue_at)?
        };
        if waiting.is_empty() {
            return Ok(());
        }
        for task in &waiting {
            // Started some other way meanwhile: only its hold is left to end.
            let running = crate::tmux::pane_alive(&crate::runtime::session_name(task));
            if !running {
                if let Err(e) = start_as(app, task, profile, scope, &decision, note.as_deref()) {
                    // Not stranded: it starts cold, and says why.
                    let note = format!("warm-up skipped: could not set up its start: {e:#}");
                    let _ = app.db.note_warmup(&task.id, profile, scope, &note);
                    tell(app, task, &note);
                }
            }
            // Queued first, then released: a crash between the two leaves it
            // held (and reaped), never neither. Queueing twice is harmless,
            // and the drain leaves a task still held alone.
            if !running {
                if let Err(e) = app.db.queue_start(&task.id, now_secs()) {
                    eprintln!("plete: could not queue task {}'s start: {e:#}", task.slug);
                }
            }
            app.db.release_warmup(&task.id, note.as_deref())?;
        }
    }
}

/// Set `task` up for the start `decision` makes of it.
fn start_as(
    app: &App,
    task: &TaskRecord,
    profile: &str,
    scope: &str,
    decision: &Decision,
    note: Option<&str>,
) -> Result<()> {
    match decision {
        Decision::Fork { base, work } => app.db.set_task_fork_base(&task.id, base, work),
        Decision::Context(text) => {
            // Its brief is in its inbox already, and a message may not be
            // longer than a message: the summary follows it.
            let section = gate::section(
                text,
                profile,
                scope,
                crate::messages::MAX_MESSAGE.saturating_sub(64),
            );
            let inbox = Inbox::lock(&tasks::task_dir(app, task))?;
            inbox.push_to(&section, None, Sender::Agent)
        }
        Decision::Cold(_) => {
            tell(app, task, note.unwrap_or("the warm-up gave it nothing"));
            Ok(())
        }
        Decision::Plain | Decision::Build => Ok(()),
    }
}

/// End the hold of every task whose build process is gone without having
/// ended it, or that has waited past its deadline: it failed, so they start
/// cold. Called by the drain and the list.
pub fn reap(app: &App) -> Result<()> {
    let now = now_secs();
    for (profile, scope, pid, due) in app.db.warmup_builds()? {
        let alive = crate::review::process_alive(pid as u32);
        let why = match (alive, now > due) {
            (false, _) => "the build ended without a result",
            (true, true) => "the build did not end in time",
            (true, false) => continue,
        };
        // A build that is gone took all its tasks with it; one that merely
        // runs late, only those past their own deadline.
        let who = Who {
            pid: Some(pid),
            overdue_at: alive.then_some(now),
        };
        finish(app, &profile, &scope, who, &Outcome::Failed(why.into()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config;
    use crate::db::tasks::{RunState, TaskKind, TaskState};
    use crate::db::Database;
    use crate::placement;

    fn lab() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let app = App {
            config: config::load_or_create(&home).unwrap(),
            db: Database::open(&config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        (dir, app)
    }

    /// Task `slug`, a child of the assistant, so what it reports is kept.
    fn task(app: &App, slug: &str) -> TaskRecord {
        let root = crate::manager::root(app).unwrap();
        let task = TaskRecord {
            id: slug.into(),
            slug: slug.into(),
            name: slug.into(),
            project: None,
            kind: TaskKind::Work,
            state: TaskState::Active,
            created_at: 0,
            last_activity: 0,
            parent_id: Some(root.id),
            placement: placement::for_new(),
            run_state: RunState::Run,
            run_state_by: None,
            max_children: None,
        };
        app.db.insert_task(&task).unwrap();
        task
    }

    /// The pid of a process that has ended and been waited for.
    fn dead_pid() -> i64 {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        i64::from(pid)
    }

    fn alive() -> i64 {
        i64::from(std::process::id())
    }

    fn cfg() -> Config {
        toml::from_str("prompt = \"map it\"\nper = \"repo\"").unwrap()
    }

    fn ready(tokens: u64) -> Ready {
        Ready {
            base: "base-1".into(),
            work: PathBuf::from("/w"),
            tokens: Some(tokens),
            context: Some("the map".into()),
        }
    }

    fn queued(app: &App) -> Vec<String> {
        app.db
            .queued_starts()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    fn hold(app: &App, slug: &str, scope: &str, pid: i64, due: i64) {
        app.db.hold_warmup(slug, "p", scope, pid, due).unwrap();
    }

    const FAR: i64 = i64::MAX;

    #[test]
    fn finishing_a_hold_leaves_the_budget_rows_alone() {
        let (_dir, app) = lab();
        task(&app, "a");
        app.db.set_budget_max("a", Some(600), Some(10)).unwrap();
        app.db.charge("a", 30, 2).unwrap();
        let used = |app: &App| {
            let b = app.db.budget("a").unwrap().unwrap();
            (b.used_secs, b.used_turns)
        };
        let before = used(&app);
        assert_eq!(before, (30, 2));
        hold(&app, "a", "r", alive(), FAR);
        let cfg = cfg();
        // Time passes while it waits; the build ends; its start is queued.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let outcome = Outcome::Built {
            cfg: &cfg,
            can_fork: true,
            ready: ready(1000),
        };
        finish(&app, "p", "r", Who::default(), &outcome).unwrap();
        assert_eq!(queued(&app), ["a"]);
        assert_eq!(used(&app), before);
    }

    #[test]
    fn a_build_that_runs_is_not_reaped_and_a_late_one_is() {
        let (_dir, app) = lab();
        task(&app, "a");
        hold(&app, "a", "r", alive(), FAR);
        reap(&app).unwrap();
        assert!(app.db.warming_up("a").unwrap());
        // Its pid lives (it may be another process's now), but its time is up.
        hold(&app, "a", "r", alive(), 1);
        reap(&app).unwrap();
        assert!(!app.db.warming_up("a").unwrap());
        assert_eq!(
            app.db.warmup_note("a").unwrap().as_deref(),
            Some("warmup failed: the build did not end in time")
        );
        assert_eq!(queued(&app), ["a"]);
    }

    #[test]
    fn a_build_forks_every_task_that_waited_for_it() {
        let (_dir, app) = lab();
        for slug in ["a", "b"] {
            task(&app, slug);
            hold(&app, slug, "r", 1, FAR);
        }
        let cfg = cfg();
        let outcome = Outcome::Built {
            cfg: &cfg,
            can_fork: true,
            ready: ready(1000),
        };
        finish(&app, "p", "r", Who::default(), &outcome).unwrap();
        for slug in ["a", "b"] {
            assert!(!app.db.warming_up(slug).unwrap());
            assert_eq!(
                app.db.task_fork_base(slug).unwrap(),
                Some(("base-1".to_string(), PathBuf::from("/w")))
            );
            assert_eq!(app.db.warmup_note(slug).unwrap(), None);
        }
        assert_eq!(queued(&app), ["a", "b"]);
        // Nobody is left for a second finisher.
        finish(&app, "p", "r", Who::default(), &outcome).unwrap();
        assert_eq!(queued(&app), ["a", "b"]);
    }

    #[test]
    fn a_failed_build_starts_every_waiter_cold_and_tells_its_parent() {
        let (_dir, app) = lab();
        for slug in ["a", "b"] {
            task(&app, slug);
            hold(&app, slug, "r", 1, FAR);
        }
        finish(
            &app,
            "p",
            "r",
            Who::default(),
            &Outcome::Failed("timed out".into()),
        )
        .unwrap();
        for slug in ["a", "b"] {
            assert_eq!(app.db.task_fork_base(slug).unwrap(), None);
            assert_eq!(
                app.db.warmup_note(slug).unwrap().as_deref(),
                Some("warmup failed: timed out")
            );
            let reports = app.db.reports_for(slug, 10).unwrap();
            let [report] = &reports[..] else {
                panic!("one report to its parent: {reports:?}");
            };
            assert!(
                report.body.starts_with("warmup failed: timed out"),
                "{report:?}"
            );
        }
        assert_eq!(queued(&app), ["a", "b"]);
    }

    #[test]
    fn a_skip_is_not_called_a_failure() {
        let (_dir, app) = lab();
        task(&app, "a");
        hold(&app, "a", "r", 1, FAR);
        let cfg = cfg();
        let mut ready = ready(1000);
        ready.context = None;
        ready.tokens = None;
        let outcome = Outcome::Built {
            cfg: &cfg,
            can_fork: true,
            ready,
        };
        finish(&app, "p", "r", Who::default(), &outcome).unwrap();
        assert_eq!(
            app.db.warmup_note("a").unwrap().as_deref(),
            Some("warm-up skipped: the warm-up left no CONTEXT.md")
        );
    }

    #[test]
    fn a_dead_build_is_reaped_without_touching_a_live_one_of_the_same_key() {
        let (_dir, app) = lab();
        let dead = dead_pid();
        task(&app, "old");
        hold(&app, "old", "r", dead, FAR);
        // A task that came after, whose hold spawned a new build for the key.
        task(&app, "new");
        hold(&app, "new", "r", alive(), FAR);
        // Another key, whose build lives.
        task(&app, "other");
        hold(&app, "other", "s", alive(), FAR);
        reap(&app).unwrap();
        assert!(!app.db.warming_up("old").unwrap());
        assert_eq!(
            app.db.warmup_note("old").unwrap().as_deref(),
            Some("warmup failed: the build ended without a result")
        );
        assert!(app.db.warming_up("new").unwrap());
        assert_eq!(app.db.warmup_note("new").unwrap(), None);
        assert!(app.db.warming_up("other").unwrap());
        assert_eq!(queued(&app), ["old"]);
    }

    #[test]
    fn an_overdue_hold_is_released_without_those_that_joined_the_same_build() {
        let (_dir, app) = lab();
        task(&app, "late");
        hold(&app, "late", "r", alive(), 1);
        task(&app, "joined");
        hold(&app, "joined", "r", alive(), FAR);
        reap(&app).unwrap();
        assert!(!app.db.warming_up("late").unwrap());
        assert!(app.db.warming_up("joined").unwrap());
        assert_eq!(queued(&app), ["late"]);
    }

    #[test]
    fn a_builds_own_finish_leaves_tasks_held_on_another_build_alone() {
        let (_dir, app) = lab();
        task(&app, "mine");
        hold(&app, "mine", "r", 11, FAR);
        task(&app, "theirs");
        hold(&app, "theirs", "r", 22, FAR);
        let who = Who {
            pid: Some(11),
            overdue_at: None,
        };
        finish(&app, "p", "r", who, &Outcome::Failed("x".into())).unwrap();
        assert!(!app.db.warming_up("mine").unwrap());
        assert!(app.db.warming_up("theirs").unwrap());
        assert_eq!(queued(&app), ["mine"]);
    }
}
