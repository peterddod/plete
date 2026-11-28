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

/// Hold `task`'s start for the warm-up of `profile` for `scope`: its brief
/// waits in its inbox, and a build is launched unless one runs for the key.
pub fn hold(app: &App, task: &TaskRecord, profile: &str, scope: &str, prompt: &str) -> Result<()> {
    if let Some(why) = crate::runtime::first_prompt_refusal(app, task) {
        anyhow::bail!("{why}");
    }
    // Its inbox, then the start lock, as a queued start takes them: a build
    // that ends meanwhile releases what it finds, or this one finds no build.
    let inbox = Inbox::lock(&tasks::task_dir(app, task))?;
    inbox.push_to(prompt, None, Sender::Agent)?;
    let _turn = run::start_lock(app)?;
    let running = app
        .db
        .warmup_build_pid(profile, scope)?
        .filter(|pid| crate::review::process_alive(*pid as u32));
    let pid = match running {
        Some(pid) => pid,
        None => i64::from(spawn(app, profile, scope)?),
    };
    app.db.hold_warmup(&task.id, profile, scope, pid)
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
/// report to its parent.
pub fn cold(app: &App, task: &TaskRecord, profile: &str, scope: &str, why: &str) {
    let note = format!("warmup failed: {why}");
    if let Err(e) = app.db.note_warmup(&task.id, profile, scope, &note) {
        eprintln!("plete: could not note task {}'s warm-up: {e:#}", task.slug);
    }
    tell(app, task, why);
}

fn tell(app: &App, task: &TaskRecord, why: &str) {
    eprintln!(
        "plete: warning: task {} starts cold: warmup failed: {why}",
        task.slug
    );
    let body = format!("warmup failed: {why}; the agent started cold");
    if let Err(e) = reports::auto_status(app, task, StatusEvent::Warmup, &body, now_secs(), 0) {
        eprintln!(
            "plete: could not report task {}'s warm-up: {e:#}",
            task.slug
        );
    }
}

/// The build of `profile` for `scope` ended with `outcome`: end the hold of
/// every task that waits on it and queue its start (a fork, or cold, with a
/// warning if it failed), for `run::drain` to make. Each task is released by
/// one caller only, so the build and a reaper may both come.
pub fn finish(app: &App, profile: &str, scope: &str, outcome: &Outcome) -> Result<()> {
    let decision = match outcome {
        Outcome::Built {
            cfg,
            can_fork,
            ready,
        } => gate::ready_for(cfg, *can_fork, ready),
        Outcome::Failed(why) => Decision::Cold(why.clone()),
    };
    let note = match &decision {
        Decision::Cold(why) => Some(format!("warmup failed: {why}")),
        _ => None,
    };
    // Under the start lock a hold cannot be added to a build that is over:
    // one that comes later finds none and builds (finds fresh) again.
    let released = {
        let _turn = run::start_lock(app)?;
        let mut released = Vec::new();
        for task in app.db.warmup_waiters(profile, scope)? {
            if app.db.release_warmup(&task.id, note.as_deref())? {
                released.push(task);
            }
        }
        released
    };
    for task in &released {
        if let Err(e) = start_as(app, task, profile, scope, &decision) {
            eprintln!("plete: could not start task {}: {e:#}", task.slug);
        }
        // Even if it could not be set up, it starts, cold.
        app.db.queue_start(&task.id, now_secs())?;
    }
    Ok(())
}

/// Set `task` up for the start `decision` makes of it.
fn start_as(
    app: &App,
    task: &TaskRecord,
    profile: &str,
    scope: &str,
    decision: &Decision,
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
        Decision::Cold(why) => {
            tell(app, task, why);
            Ok(())
        }
        Decision::Plain | Decision::Build => Ok(()),
    }
}

/// End the hold of every task whose build process is gone without having
/// ended it: it failed, so they start cold. Called by the drain and the list.
pub fn reap(app: &App) -> Result<()> {
    for (profile, scope, pid) in app.db.warmup_builds()? {
        if crate::review::process_alive(pid as u32) {
            continue;
        }
        let why = "the build ended without a result".to_string();
        finish(app, &profile, &scope, &Outcome::Failed(why))?;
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

    fn task(app: &App, slug: &str) -> TaskRecord {
        let task = TaskRecord {
            id: slug.into(),
            slug: slug.into(),
            name: slug.into(),
            project: None,
            kind: TaskKind::Work,
            state: TaskState::Active,
            created_at: 0,
            last_activity: 0,
            parent_id: None,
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

    #[test]
    fn a_hold_is_no_queued_start_and_charges_nothing() {
        let (_dir, app) = lab();
        let a = task(&app, "a");
        app.db.set_budget_max("a", Some(600), Some(10)).unwrap();
        let before = app.db.budget("a").unwrap().unwrap();
        app.db
            .hold_warmup(&a.id, "p", "r", i64::from(std::process::id()))
            .unwrap();
        // Held for a build: not among the starts `max_live` queues, nor live.
        assert!(queued(&app).is_empty());
        assert!(!run::live_set(&app).unwrap().contains("a"));
        assert!(app.db.warming_up("a").unwrap());
        assert_eq!(
            app.db.budget("a").unwrap().unwrap().used_secs,
            before.used_secs
        );
        // Nothing reaps a build that runs.
        reap(&app).unwrap();
        assert!(app.db.warming_up("a").unwrap());
    }

    #[test]
    fn a_build_forks_every_task_that_waited_for_it() {
        let (_dir, app) = lab();
        for slug in ["a", "b"] {
            let t = task(&app, slug);
            app.db.hold_warmup(&t.id, "p", "r", 1).unwrap();
        }
        let cfg = cfg();
        let outcome = Outcome::Built {
            cfg: &cfg,
            can_fork: true,
            ready: ready(1000),
        };
        finish(&app, "p", "r", &outcome).unwrap();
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
        finish(&app, "p", "r", &outcome).unwrap();
        assert_eq!(queued(&app), ["a", "b"]);
    }

    #[test]
    fn a_failed_build_starts_every_waiter_cold_with_a_warning() {
        let (_dir, app) = lab();
        for slug in ["a", "b"] {
            let t = task(&app, slug);
            app.db.hold_warmup(&t.id, "p", "r", 1).unwrap();
        }
        finish(&app, "p", "r", &Outcome::Failed("timed out".into())).unwrap();
        for slug in ["a", "b"] {
            assert_eq!(app.db.task_fork_base(slug).unwrap(), None);
            assert_eq!(
                app.db.warmup_note(slug).unwrap().as_deref(),
                Some("warmup failed: timed out")
            );
        }
        assert_eq!(queued(&app), ["a", "b"]);
    }

    #[test]
    fn a_dead_build_is_reaped_and_its_tasks_start_cold() {
        let (_dir, app) = lab();
        let a = task(&app, "a");
        app.db.hold_warmup(&a.id, "p", "r", dead_pid()).unwrap();
        // Another key, whose build lives.
        let b = task(&app, "b");
        app.db
            .hold_warmup(&b.id, "p", "other", i64::from(std::process::id()))
            .unwrap();
        reap(&app).unwrap();
        assert!(!app.db.warming_up("a").unwrap());
        assert_eq!(
            app.db.warmup_note("a").unwrap().as_deref(),
            Some("warmup failed: the build ended without a result")
        );
        assert_eq!(queued(&app), ["a"]);
        assert!(app.db.warming_up("b").unwrap());
    }
}
