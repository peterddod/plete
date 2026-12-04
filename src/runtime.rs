//! A task's agent at runtime: started in the task's tmux session with
//! plete's hooks, stopped with the task, and what it is doing now.
//!
//! An agent whose harness supports it gets a session id chosen by plete, so
//! the session is recorded before the agent even runs, and hooks that report
//! its status and let it run `plete worktree` and `plete ls` without asking
//! (for Claude Code, a `--settings` file under `$PLETE_HOME/run`, see
//! [`hook_args`]). Nothing is written into the task or any repository for
//! this. An agent whose harness supports none of it
//! just runs in the session, with no status and no sessions.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use uuid::Uuid;

use crate::agent::AgentSpec;
use crate::cd;
use crate::config::{AssistantConfig, PermissionsConfig, PrMode, PushPolicy, RoleRules};
use crate::context::App;
use crate::db::anchors::AnchorKind;
use crate::db::tasks::{Role, TaskKind, TaskRecord, TaskSessionRecord};
use crate::harness::{self, HookSetup};
use crate::identity;
use crate::manager::run::{self, StartGate, StartGuard};
use crate::messages::{self, Delivered, Inbox, TmuxAgent};
use crate::permissions;
use crate::placement::{self, NodeRuntime};
use crate::profiles;
use crate::projects;
use crate::startup;
use crate::status::{self, Activity};
use crate::tasks;
use crate::tmux;
use crate::worktrees::now_secs;

/// What the agent may run without a permission prompt: the commands the
/// built-in plete skill tells it to use.
const ALLOWED: [&str; 3] = ["plete worktree", "plete ls", "plete report"];

/// The task's tmux session.
pub fn session_name(task: &TaskRecord) -> String {
    session_name_for(&task.slug)
}

/// [`session_name`] among `sessions`, listed once for a loop over many tasks.
pub fn session_name_in(sessions: &[String], task: &TaskRecord) -> String {
    tmux::pick_session(sessions, &task.slug)
}

/// The tmux session of whatever has `slug`: see [`tmux::find_session`].
pub fn session_name_for(slug: &str) -> String {
    tmux::find_session(slug)
}

/// The outcome of [`ensure_running`].
pub struct Running {
    pub tmux_session: String,
    pub started: Started,
    pub warnings: Vec<String>,
}

/// Whether [`ensure_running`] started the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// It was not running, and was started now.
    Now,
    /// It was running already, and was given no prompt.
    AlreadyRunning,
    /// `live` of `max` tasks in the tree run already (`[managers]
    /// max_live`): it is queued to start when one ends, and `prompt` is
    /// handed back for its inbox.
    Queued {
        live: u32,
        max: u32,
        prompt: Option<String>,
    },
}

/// How a start gets past `[managers] max_live` (M22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Queued while it is full.
    Gate,
    /// Started anyway, with a warning: the user opening it at a terminal
    /// asked for it. A held task is refused either way.
    Bypass,
}

/// Make sure the task's agent is running where its placement says, starting
/// it if not: resuming `session` when given, else the task's latest
/// session, else a new one. An agent this starts gets `prompt` as its first
/// prompt; one already running does not. Given none, it starts with what
/// waits in its inbox, as a drain would (a brief queued on `max_live`, a
/// message held while it could not start), in `session` when one is named. A start is admitted first
/// ([`run::admit_start`]): refused while the task is held, and by
/// `admission` while `max_live` tasks run.
pub fn ensure_running(
    app: &App,
    task: &TaskRecord,
    session: Option<&str>,
    prompt: Option<&str>,
    admission: Admission,
) -> Result<Running> {
    match task.kind {
        TaskKind::Assistant => bail!("the assistant's sessions are opened with `plete chat`"),
        TaskKind::Setup => bail!("the setup agent is started with `plete setup`"),
        TaskKind::Work => {}
    }
    // Running already: nothing starts, so there is nothing to admit, and a
    // held task's live pane is still there to attach to (M16). Attached to
    // only: one gone meanwhile is not started here, unadmitted.
    let name = session_name(task);
    if tmux::has_session(&name) && tmux::pane_alive(&name) {
        placement::runtime_for(task)?;
        return already_running(app, task, &name, session);
    }
    // Its inbox, then the start lock (M22), as a drain takes them. Only for
    // a task directory that is there: a missing one is the start's to refuse.
    // Refused now, not once a queued or held start comes to be made.
    if prompt.is_some() {
        if let Some(why) = first_prompt_refusal(app, task) {
            bail!(why);
        }
    }
    let dir = tasks::task_dir(app, task);
    let inbox = match prompt {
        None if dir.is_dir() => Some(Inbox::lock(&dir)?),
        _ => None,
    };
    let (guard, over) = match admission {
        Admission::Gate => match run::admit_start(app, task)? {
            StartGate::Go(guard) => (guard, None),
            StartGate::Queue { live, max, .. } => {
                return Ok(Running {
                    tmux_session: name,
                    started: Started::Queued {
                        live,
                        max,
                        prompt: prompt.map(str::to_string),
                    },
                    warnings: Vec::new(),
                })
            }
            StartGate::Held(holder) => bail!(run::held_refusal(task, &holder)),
            StartGate::Warming => bail!(warming_refusal(task)),
        },
        Admission::Bypass => match app.db.warming_up(&task.id)? {
            true => bail!(warming_refusal(task)),
            false => run::admit_over(app, task)?,
        },
    };
    let mut running = match &inbox {
        Some(inbox) => start_with_inbox(app, task, session, inbox, &guard)?,
        None => ensure_running_admitted(app, task, session, prompt, &guard)?,
    };
    if let Some((live, max)) = over {
        let (cap, _) = run::max_live_of();
        running
            .warnings
            .push(format!("over {cap} ({live}/{max} live already)"));
    }
    Ok(running)
}

/// [`ensure_running`] for a start admitted already, under `_guard`: what
/// holds it passes it down, as the start lock is not taken twice.
pub fn ensure_running_admitted(
    app: &App,
    task: &TaskRecord,
    session: Option<&str>,
    prompt: Option<&str>,
    _guard: &StartGuard,
) -> Result<Running> {
    match task.kind {
        TaskKind::Assistant => bail!("the assistant's sessions are opened with `plete chat`"),
        TaskKind::Setup => bail!("the setup agent is started with `plete setup`"),
        TaskKind::Work => {}
    }
    let running = placement::runtime_for(task)?.start(app, task, session, prompt)?;
    // Started, however it was admitted: no longer waits on `max_live` or a
    // resume, or a drain would start it again once it ends.
    if running.started == Started::Now {
        app.db.unqueue(&task.id)?;
    }
    Ok(running)
}

/// Start `task`, admitted under `guard`, resuming `session` when given,
/// with what waits for it in its locked `inbox` as its first prompt, as much of it as fits, or with none
/// when nothing does, or when its harness takes no first prompt from plete
/// (what waits is left for a delivery to type in once it runs).
pub fn start_with_inbox(
    app: &App,
    task: &TaskRecord,
    session: Option<&str>,
    inbox: &Inbox,
    guard: &StartGuard,
) -> Result<Running> {
    let takes_prompt = AgentSpec::from_config(&app.config)
        .is_ok_and(|spec| spec.harness.prompt_args("").is_some());
    if !takes_prompt || inbox.read_for(None)?.is_empty() {
        return ensure_running_admitted(app, task, session, None, guard);
    }
    let agent = TmuxAgent::new(app, task).keep_warnings().resuming(session);
    let started = match messages::start_with_queue(inbox, &agent, Some(guard))? {
        // It came up meanwhile, and was typed the queue.
        Delivered::Typed => Started::AlreadyRunning,
        _ => Started::Now,
    };
    Ok(Running {
        tmux_session: session_name(task),
        started,
        warnings: agent.warnings(),
    })
}

/// A task's agent in a tmux session on this machine: the runtime of
/// [`placement::Placement::Local`].
pub struct LocalTmux;

impl NodeRuntime for LocalTmux {
    fn start(
        &self,
        app: &App,
        task: &TaskRecord,
        session: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<Running> {
        start_tmux(app, task, session, prompt)
    }

    fn interrupt(&self, app: &App, task: &TaskRecord) -> Result<Interrupted> {
        interrupt_tmux(app, task)
    }
}

/// [`ensure_running`] in the task's tmux session.
fn start_tmux(
    app: &App,
    task: &TaskRecord,
    session: Option<&str>,
    prompt: Option<&str>,
) -> Result<Running> {
    tmux::require()?;
    let name = session_name(task);
    if live_session(&name)? {
        return already_running(app, task, &name, session);
    }

    let mut warnings = Vec::new();
    let mut spec = AgentSpec::from_config(&app.config)?;
    // The project's own arguments; a project since deleted or broken costs
    // only those, not the task.
    match projects::agent_args(app, task) {
        Ok(args) => spec.argv.extend(args),
        Err(e) => warnings.push(format!("no agent arguments from the task's project: {e:#}")),
    }
    // The project's shared docs, outside the task, for its agent to read and,
    // when it may, to write.
    let docs = match (&task.project, task.kind) {
        (Some(project), TaskKind::Work) => match projects::ensure_docs(app, project) {
            Ok(docs) => spec.harness.add_dir_args(&docs).map(|args| {
                spec.argv.extend(args);
                docs
            }),
            Err(e) => {
                warnings.push(format!("no shared docs for project {project}: {e:#}"));
                None
            }
        },
        _ => None,
    };
    let dir = tasks::task_dir(app, task);
    if !dir.is_dir() {
        bail!("the task directory {} is missing", dir.display());
    }
    // Read at each start, so an edit takes effect; one gone or broken since
    // stops the start rather than run the agent without it.
    let profile = profiles::of_task(app, task)?;
    if let Some(profile) = &profile {
        let inline = settings_dir(&app.home, &task.id).join("mcp.json");
        if let Some(file) = profiles::mcp_file(profile, &inline)? {
            match spec.harness.mcp_args(&file) {
                Some(args) => spec.argv.extend(args),
                None => bail!(
                    "profile {} names MCP servers, which {} cannot be given",
                    profile.name,
                    spec.harness.name()
                ),
            }
        }
        let rules = &profile.settings.permissions;
        let has_rules = !rules.allow.is_empty() || !rules.deny.is_empty();
        if has_rules && !spec.supports_sessions() {
            warnings.push(format!(
                "profile {}'s [permissions] rules are not given: {} takes no hooks from plete",
                profile.name,
                spec.harness.name()
            ));
        }
        // A planner hears from the tasks under it as a manager did, so it
        // needs what a manager's harness had; and a manager's home is
        // tidied the first time it starts as one.
        if profile.name == "planner" {
            tasks::manager_harness(spec.harness)?;
            let templates = crate::config::templates_dir(&app.home);
            warnings.extend(crate::manager::retire_home(&dir, &templates));
        }
        warnings.extend(profiles::install_skills(
            app,
            profile,
            task.project.as_deref(),
            &dir,
        ));
    }
    // After the project's arguments, so a `--model` there wins too; the
    // profile's over `[models]`.
    // A planner, as every manager now is, takes `[models] manager`.
    let role = tasks::role(app, task);
    let model = profile
        .as_ref()
        .and_then(|p| p.settings.model.as_deref())
        .or(app.config.models.for_role(role));
    let spec = spec.with_model(model);
    // Refused before anything is read for the launch, as it always was.
    if prompt.is_some() && spec.harness.prompt_args("").is_none() {
        bail!(no_first_prompt(&spec, &task.slug));
    }
    // Only a harness with sessions has hooks to install, or sessions to pick.
    let known_sessions = match spec.supports_sessions() {
        true => app.db.list_task_sessions(&task.id)?,
        false => Vec::new(),
    };
    // Its one session, unless another is named.
    let current = match (session, spec.supports_sessions()) {
        (None, true) => task_session(app, task, &dir, &known_sessions)?,
        _ => None,
    };
    let session = session.or(current.as_deref());
    let hooks = match spec.supports_sessions() {
        true => {
            let exe = crate::paths::plete_exe()?;
            let mut hooks = task_hooks(app, task, spec.harness, exe)?;
            // The profile's rules, after `[permissions.task]`'s.
            if let Some(profile) = &profile {
                let rules = &profile.settings.permissions;
                hooks.extra_allow.extend(rules.allow.iter().cloned());
                hooks.extra_deny.extend(rules.deny.iter().cloned());
            }
            if let Some(docs) = docs.as_deref() {
                let rules = spec.harness.edit_rules(docs);
                match projects::may_write_docs(app, task) {
                    true => hooks.extra_allow.extend(rules),
                    false => hooks.extra_deny.extend(rules),
                }
            }
            Some(hooks)
        }
        false => None,
    };
    let launch = Launch {
        id: task.id.clone(),
        slug: task.slug.clone(),
        subject: format!("task {}", task.slug),
        name: task.name.clone(),
        dir,
        known_sessions,
        fork_base: match spec.supports_sessions() {
            true => app.db.task_fork_base(&task.id)?,
            false => None,
        },
        ungated_warning: task.parent_id.is_some(),
        spec,
        hooks,
        warnings,
        env: profile
            .map(|p| p.settings.env.into_iter().collect())
            .unwrap_or_default(),
    };
    let running = launch_tmux(
        app,
        &launch,
        session,
        prompt,
        |pane| {
            identity::record(
                &app.db,
                &task.id,
                AnchorKind::Pane,
                Some(&pane.id),
                pane.pid,
            )
        },
        |id| {
            let now = now_secs();
            app.db.upsert_task_session(&TaskSessionRecord {
                session_id: id.to_string(),
                task_id: task.id.clone(),
                parent_id: None,
                name: task.name.clone(),
                created_at: now,
                last_activity: now,
            })?;
            app.db.set_task_session(&task.id, id)
        },
    )?;
    let _ = app.db.touch_task(&task.id, now_secs());
    Ok(running)
}

/// What [`launch_tmux`] needs of the one whose agent it starts.
pub struct Launch {
    /// Its id, as its hooks and `$PLETE_TASK_ID` give it.
    pub id: String,
    /// Names its tmux session ([`session_name_for`]).
    pub slug: String,
    /// What messages call it: `task fix-x`, `review api#7`.
    pub subject: String,
    /// The name its sessions start under.
    pub name: String,
    /// Where the agent runs, and keeps its status.
    pub dir: PathBuf,
    /// The agent's command and harness, with any arguments of its own.
    pub spec: AgentSpec,
    /// The sessions the index has recorded for it.
    pub known_sessions: Vec<TaskSessionRecord>,
    /// A session, and the directory it ran in, for a start with no session
    /// of its own to fork instead of starting cold.
    pub fork_base: Option<(String, PathBuf)>,
    /// Environment its agent starts with besides plete's own (its agent
    /// profile's `env`).
    pub env: Vec<(String, String)>,
    /// plete's hooks for it; none for a harness that keeps no sessions.
    pub hooks: Option<HookSetup>,
    /// Warn when the harness has no deny rules: it has a parent.
    pub ungated_warning: bool,
    /// What there is to warn of already.
    pub warnings: Vec<String>,
}

/// Whether tmux session `name` has an agent running. With `remain-on-exit`
/// set, a session outlives its agent; one with nothing left running in it
/// is replaced rather than attached to.
pub fn live_session(name: &str) -> Result<bool> {
    if tmux::has_session(name) && !tmux::pane_alive(name) {
        tmux::kill(name)?;
    }
    Ok(tmux::has_session(name))
}

/// Start `launch`'s agent in its tmux session, which is not running,
/// resuming `session` when given, else its latest, else a new one, with
/// `prompt` as its first prompt. `record_session` records the session
/// picked, before the launch; `record_anchor` the pane, once it is there.
pub fn launch_tmux(
    app: &App,
    launch: &Launch,
    session: Option<&str>,
    prompt: Option<&str>,
    record_anchor: impl FnOnce(&tmux::Pane) -> Result<()>,
    record_session: impl FnOnce(&str) -> Result<()>,
) -> Result<Running> {
    let name = session_name_for(&launch.slug);
    let spec = &launch.spec;
    let mut warnings = launch.warnings.clone();
    let (argv, session_id) = launch_argv(app, launch, session, prompt, record_session)?;
    warnings.extend(spec.version_warning());
    if launch.ungated_warning && spec.harness.enforcement() == harness::Enforcement::None {
        warnings.push(format!(
            "{} has no deny rules, so {}'s agent is not stopped from force-pushing or \
             merging; only plete's own commands are gated",
            spec.harness.name(),
            launch.subject
        ));
    }
    let hooks = spec.has_hooks();
    if let Err(e) = status::mark_launched(&launch.dir, hooks, prompt.is_some()) {
        warnings.push(format!("could not note the agent's launch: {e:#}"));
    }
    let home = app.home.to_string_lossy();
    let mut env = vec![
        (tasks::TASK_ID_ENV, launch.id.as_str()),
        // The agent's own `plete` calls and hooks must find this index, not
        // whatever the tmux server's environment says.
        ("PLETE_HOME", home.as_ref()),
        // Blank, in case a server started elsewhere has one: an agent's
        // `plete worktree add` must not move the user's shell.
        (cd::CD_FILE_ENV, ""),
    ];
    let new_home = app.new_home.as_deref().map(|h| h.to_string_lossy());
    if let Some(new_home) = &new_home {
        env.push((crate::env::NEW_HOME_VAR, new_home.as_ref()));
    }
    // A profile may not set plete's own (checked as it is read).
    env.extend(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let pane = tmux::new_session(&name, &launch.dir, &env, &argv)?;
    if let Err(e) = record_anchor(&pane) {
        warnings.push(identity::unidentified(&launch.slug, &e));
    }
    // Something to see it through a startup prompt, which no hook reports.
    if hooks {
        if let Err(e) = startup::launch(app, &launch.id, &launch.dir, session_id.as_deref()) {
            warnings.push(format!("could not watch the agent start: {e:#}"));
        }
    }
    Ok(Running {
        tmux_session: name,
        started: Started::Now,
        warnings,
    })
}

/// The task's agent, running already in tmux session `name`: attached to,
/// not started, with what to warn of.
fn already_running(
    app: &App,
    task: &TaskRecord,
    name: &str,
    session: Option<&str>,
) -> Result<Running> {
    let mut warnings = Vec::new();
    // Only a pane plete started is the task's agent: one made some other
    // way, or by a plete from before anchors, is never adopted as it.
    let anchors = app.db.task_anchors(&task.id, AnchorKind::Pane)?;
    if !anchors.iter().any(identity::live) {
        warnings.push(format!(
            "tmux session {name} was started by an older plete or outside plete, so plete \
             cannot confirm its agent is task {}'s and refuses its plete commands; `plete task \
             restart {}` resumes it in a new one, or from a terminal outside plete's tmux \
             sessions, `plete task adopt {}` vouches for it",
            task.slug, task.slug, task.slug
        ));
    }
    if let Some(id) = session {
        warnings.push(format!(
            "the agent is already running in tmux session {name}, so session {id} was not \
             resumed; end it there and open the task again to switch"
        ));
    }
    Ok(Running {
        tmux_session: name.to_string(),
        started: Started::AlreadyRunning,
        warnings,
    })
}

/// Why the agent of the task or review `slug` cannot be started with a
/// first prompt on `spec`.
fn no_first_prompt(spec: &AgentSpec, slug: &str) -> String {
    format!(
        "{} takes no first prompt from plete; start it with `plete task open {}` and send \
         the message once it is running",
        spec.display(),
        slug
    )
}

/// Why `task`'s agent cannot be started with a first prompt, when its
/// harness takes none from plete: asked before a start with one is queued
/// or held, as well as made, so a brief or message is never left waiting
/// for a start that would not give it.
pub fn first_prompt_refusal(app: &App, task: &TaskRecord) -> Option<String> {
    first_prompt_refusal_for(app, &task.slug)
}

/// [`first_prompt_refusal`] for the agent of the task or review `slug`.
pub fn first_prompt_refusal_for(app: &App, slug: &str) -> Option<String> {
    let spec = AgentSpec::from_config(&app.config).ok()?;
    match spec.harness.prompt_args("") {
        Some(_) => None,
        None => Some(no_first_prompt(&spec, slug)),
    }
}

/// Why a task held for a warm-up build is not started by hand.
fn warming_refusal(task: &TaskRecord) -> String {
    format!(
        "task {} is warming up: its agent starts with its brief when the warm-up ends",
        task.slug
    )
}

/// The agent's command line. When its harness supports it, it resumes or
/// starts a recorded session, carries plete's hooks and, given one, its
/// first prompt.
fn launch_argv(
    app: &App,
    launch: &Launch,
    session: Option<&str>,
    prompt: Option<&str>,
    record_session: impl FnOnce(&str) -> Result<()>,
) -> Result<(Vec<String>, Option<String>)> {
    let spec = &launch.spec;
    let mut argv = spec.argv.clone();
    if prompt.is_some() && spec.harness.prompt_args("").is_none() {
        bail!(no_first_prompt(spec, &launch.slug));
    }
    if !spec.supports_sessions() {
        if let Some(id) = session {
            bail!(
                "{} keeps no sessions plete knows of, so session {id} cannot be resumed",
                spec.display()
            );
        }
        return Ok((argv, None));
    }

    let (id, mut start) = pick_session(launch, session)?;
    // A fork looks for its base where its own transcripts are kept. A base
    // that cannot be seeded (pruned, say) is a broken cache, which never
    // keeps a task from starting: it starts cold.
    if let Start::Fork(base, from) = &start {
        if let Err(e) = spec.harness.seed_session(from, &launch.dir, base) {
            eprintln!(
                "warning: could not fork {}'s warm-up session {base}, starting cold ({e:#})",
                launch.subject
            );
            start = Start::New;
        }
    }
    // Recorded before launch, so the session is known even if the agent
    // never gets as far as its first hook. A fork's base never is.
    record_session(&id)?;
    let args = match &start {
        Start::Resume => spec.harness.resume_args(&id),
        Start::New => spec.harness.new_session_args(&id, &launch.name),
        Start::Fork(base, _) => spec.harness.fork_args(base, &id, &launch.name),
    };
    argv.extend(args.unwrap_or_default());
    let hooks = launch
        .hooks
        .as_ref()
        .context("a harness with sessions needs hooks")?;
    // The agent is not running, so no other session's file is in use.
    argv.extend(hook_args(&app.home, spec.harness, hooks, &id, &[])?);
    if let Some(prompt) = prompt {
        argv.extend(spec.harness.prompt_args(prompt).unwrap_or_default());
    }
    Ok((argv, Some(id)))
}

/// How a launch's session starts.
#[derive(Debug, PartialEq, Eq)]
enum Start {
    New,
    Resume,
    /// A new session that begins as a copy of this one, run in this
    /// directory.
    Fork(String, PathBuf),
}

/// Which session to run, and how it starts. A recorded session that never
/// got a transcript (the agent died before writing one) cannot be resumed,
/// so it is started afresh under the same id. A start with no session at
/// all forks the launch's fork base, when it has one and the harness can.
fn pick_session(launch: &Launch, session: Option<&str>) -> Result<(String, Start)> {
    let (spec, dir, known) = (&launch.spec, &launch.dir, &launch.known_sessions);
    let id = match session {
        Some(id) => {
            let id = id.trim();
            if !status::valid_session_id(id) {
                bail!("{id:?} is not a session id");
            }
            if !known.iter().any(|s| s.session_id == id) && !spec.harness.has_session(dir, id) {
                bail!(
                    "{} has no session {id} that plete or {} knows of",
                    launch.subject,
                    spec.harness.name()
                );
            }
            id.to_string()
        }
        // A rotation starts a session of its own, whatever the task has had.
        None if crate::tasks::rotated(dir, crate::worktrees::now_secs()) => {
            return Ok((Uuid::new_v4().to_string(), Start::New));
        }
        None => match latest_session(dir, known) {
            Some(id) => id,
            None => {
                let fork = launch.fork_base.as_ref().filter(|_| {
                    spec.harness.can_fork() && spec.harness.fork_args("", "", "").is_some()
                });
                let start = match fork {
                    Some((base, from)) => Start::Fork(base.clone(), from.clone()),
                    None => Start::New,
                };
                return Ok((Uuid::new_v4().to_string(), start));
            }
        },
    };
    let start = match spec.harness.has_session(dir, &id) {
        true => Start::Resume,
        false => Start::New,
    };
    Ok((id, start))
}

/// The one session of a work task or manager, the one it resumes: the one
/// set for it, else (for a task from before there was one, or one set to a
/// session since forgotten) its latest.
pub fn task_session(
    app: &App,
    task: &TaskRecord,
    dir: &Path,
    known: &[TaskSessionRecord],
) -> Result<Option<String>> {
    Ok(match app.db.task_session(&task.id)? {
        Some(id) if known.iter().any(|s| s.session_id == id) => Some(id),
        _ => latest_session(dir, known),
    })
}

/// The task's most recently active session, by what the index recorded and
/// what its hooks reported since.
pub fn latest_session(dir: &Path, known: &[TaskSessionRecord]) -> Option<String> {
    known
        .iter()
        .max_by_key(|s| {
            let reported = status::read_status(dir, &s.session_id).map_or(0, |st| st.at);
            (s.last_activity.max(reported), s.created_at)
        })
        .map(|s| s.session_id.clone())
}

/// Whether an agent run by `harness` gets a wake channel: when the harness
/// has one and `[harness] wake` is not off.
pub fn wake(app: &App, harness: &dyn harness::Harness) -> bool {
    harness.wake_hook() && app.config.wake()
}

/// plete's hooks for a task's agent run by `harness`, with what it is denied
/// ([`permissions::task_deny`]: nothing, for a top-level task, unless
/// `[permissions] guards`), the read-only `gh` commands pre-approved,
/// the rules of its role in `[permissions]` ([`with_config_rules`]) and its
/// wake channel ([`wake`]). A manager, started with nobody at its pane, also
/// has the commands of what it holds pre-approved, read at each start, as
/// the assistant has those of `[assistant] allow`; a work task with a parent
/// has those of plete's own when it holds `task.create`. A work task has
/// [`permissions::PUSH_ALLOW`] too under `[permissions] push = "branches"`.
/// A work task also has the rules of its PR policy ([`pr_rules`]).
fn task_hooks(
    app: &App,
    task: &TaskRecord,
    harness: &dyn harness::Harness,
    exe: std::path::PathBuf,
) -> Result<HookSetup> {
    let mut allow = ALLOWED.map(str::to_string).to_vec();
    allow.extend(permissions::GH_READ_ONLY.iter().map(|c| c.to_string()));
    let held: Vec<String> = match task.kind {
        TaskKind::Work if task.parent_id.is_some() => permissions::effective(app, task)?,
        _ => Vec::new(),
    }
    .into_iter()
    .map(str::to_string)
    .collect();
    // A work task only once it holds something (its parent granted it), and
    // only plete's own commands of what it holds: it is asked at the prompt
    // for the rest. The capability gate still enforces at run time.
    let work = task.kind == TaskKind::Work;
    if !work || !held.is_empty() {
        for command in permissions::allowed_commands(&held) {
            // The assistant's todo list, which a task keeps by hand.
            let own = permissions::OWN.contains(&command.as_str());
            let outside = work && !command.starts_with("plete ");
            if !own && !outside && !allow.contains(&command) {
                allow.push(command);
            }
        }
    }
    if task.kind == TaskKind::Work {
        match app.config.permissions.push() {
            PushPolicy::Branches => {
                allow.extend(permissions::PUSH_ALLOW.iter().map(|c| c.to_string()))
            }
            PushPolicy::Ask => {}
        }
    }
    let mut deny = permissions::task_deny(app, task)?;
    if task.kind == TaskKind::Work {
        let (allows, denies) = pr_rules(tasks::pr_mode(app, task)?);
        allow.extend(allows.iter().map(|c| c.to_string()));
        for command in denies {
            if !deny.iter().any(|d| d == command) {
                deny.push(command.to_string());
            }
        }
    }
    let hooks = HookSetup {
        exe,
        task_id: task.id.clone(),
        allow,
        deny,
        extra_allow: Vec::new(),
        extra_deny: Vec::new(),
        environment: None,
        wake: wake(app, harness),
    };
    Ok(with_config_rules(
        hooks,
        &app.config.permissions,
        tasks::role(app, task),
    ))
}

/// What a work task under PR policy `mode` is let run, and denied: `auto`
/// and `draft` open PRs without asking, `draft` only as drafts it may not
/// mark ready, and `ask` opens none, so it reports a question instead.
fn pr_rules(mode: PrMode) -> (&'static [&'static str], &'static [&'static str]) {
    match mode {
        PrMode::Auto => (&["gh pr create"], &[]),
        PrMode::Draft => (&["gh pr create"], &["gh pr ready"]),
        PrMode::Ask => (&[], &["gh pr create"]),
    }
}

/// `hooks` with what `[permissions]` adds for an agent of `role`: the rules
/// of its role, after plete's own, and the classifier's context when
/// `classifier_context` is on.
pub fn with_config_rules(hooks: HookSetup, config: &PermissionsConfig, role: Role) -> HookSetup {
    let rules = match role {
        Role::Work => &config.task,
        Role::Planner => &config.manager,
        Role::Assistant => &config.assistant,
        // Its rules are its own ([`crate::setup::hooks`]), whatever config says.
        Role::Setup => return hooks,
    };
    with_rules(hooks, config, rules)
}

/// [`with_config_rules`] for a review's agent: `[permissions.review]`.
pub fn with_review_rules(hooks: HookSetup, config: &PermissionsConfig) -> HookSetup {
    with_rules(hooks, config, &config.review)
}

fn with_rules(mut hooks: HookSetup, config: &PermissionsConfig, rules: &RoleRules) -> HookSetup {
    hooks.extra_allow = rules.allow.clone();
    hooks.extra_deny = rules.deny.clone();
    hooks.environment = config
        .classifier_context()
        .then(|| permissions::CLASSIFIER_CONTEXT.to_string());
    hooks
}

/// plete's hooks for the assistant, pre-approving the read-only plete and
/// `gh` commands and those of each capability `[assistant] allow` lists, so
/// allowed actions do not prompt, and, when `guards` (`[permissions]
/// guards`), denying force-pushes, merges outside `plete pr merge` and
/// pushes to any of `branches`; with its wake channel when `wake` (see
/// [`wake`]).
pub fn assistant_hooks(
    exe: std::path::PathBuf,
    settings: &AssistantConfig,
    guards: bool,
    force_push: bool,
    branches: &[String],
    task_id: &str,
    wake: bool,
) -> HookSetup {
    let mut allow = permissions::allowed_commands(&settings.effective_allow());
    allow.extend(permissions::GH_READ_ONLY.iter().map(|c| c.to_string()));
    HookSetup {
        exe,
        task_id: task_id.to_string(),
        allow,
        deny: if guards {
            permissions::denied_commands(branches, force_push)
        } else {
            Vec::new()
        },
        extra_allow: Vec::new(),
        extra_deny: Vec::new(),
        environment: None,
        wake,
    }
}

/// Where the settings files of task `task_id`'s launches go: under
/// `$PLETE_HOME/run`, outside the task and every worktree, so nothing is
/// written where the agent works.
pub fn settings_dir(home: &Path, task_id: &str) -> PathBuf {
    home.join("run").join(task_id)
}

/// plete's hooks as the arguments of a launch of `session`. A harness that
/// reads them from a file ([`Harness::hook_file`]) gets one, readable by the
/// user alone, at `<session>.json` in [`settings_dir`], and the arguments
/// name it: on the command line they would share tmux's 16KB limit with
/// the first prompt, and each hook or rule added would push out another.
/// The file is replaced whole at each launch, never truncated where a
/// running agent may read it, and goes with the task (archive, delete).
/// The launch also removes the files of the task's other sessions, but for
/// those in `running` and any written in the last [`SETTINGS_GRACE`] (a
/// launch racing this one), so a task whose sessions come and go, like the
/// assistant's chats, keeps no more than it runs.
pub fn hook_args(
    home: &Path,
    harness: &dyn harness::Harness,
    hooks: &HookSetup,
    session: &str,
    running: &[String],
) -> Result<Vec<String>> {
    if !status::valid_session_id(session) {
        bail!("{session:?} is not a session id");
    }
    if !status::valid_session_id(&hooks.task_id) {
        bail!("{:?} is not a task id", hooks.task_id);
    }
    let path = settings_dir(home, &hooks.task_id).join(format!("{session}.json"));
    match harness.hook_file(hooks, &path) {
        Some((contents, args)) => {
            write_private(&path, &contents)
                .with_context(|| format!("write the agent's settings to {}", path.display()))?;
            prune_settings(&path, running);
            Ok(args)
        }
        None => Ok(harness.hook_args(hooks).unwrap_or_default()),
    }
}

/// How recently written a settings file is left alone when another launch
/// prunes: long enough for its agent to have read it.
const SETTINGS_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// Remove the `<session>.json` files beside `kept` but for `kept` itself,
/// those of the `running` sessions and those written within
/// [`SETTINGS_GRACE`]. Best effort: a file left behind goes with the task.
fn prune_settings(kept: &Path, running: &[String]) {
    let Some(dir) = kept.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == kept || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(session) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if running.iter().any(|r| r == session) {
            continue;
        }
        let recent = entry
            .metadata()
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().map_or(true, |age| age < SETTINGS_GRACE))
            .unwrap_or(true);
        if !recent {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Write `contents` to `path` with mode 0600, in a directory only the user
/// can enter, through a new file renamed into place.
fn write_private(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let Some(dir) = path.parent() else {
        bail!("{} has no directory", path.display());
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| file.write_all(contents.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// Remove the settings files of task `task_id`'s launches, once its agent
/// is stopped.
pub fn remove_settings(home: &Path, task_id: &str) -> Result<()> {
    if !status::valid_session_id(task_id) {
        bail!("{task_id:?} is not a task id");
    }
    let dir = settings_dir(home, task_id);
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("remove {}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// End the task's agent, if it is running, returning once it and everything
/// it started have exited. Without tmux there is none.
pub fn stop(task: &TaskRecord) -> Result<()> {
    stop_session(&task.slug)
}

/// End the agent in the tmux session of whatever has `slug`, if it is
/// running.
pub fn stop_session(slug: &str) -> Result<()> {
    if !tmux::available() {
        return Ok(());
    }
    tmux::kill(&session_name_for(slug))
}

/// What [`interrupt`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Interrupted {
    /// The keys were pressed: the agent's turn ends, its session goes on.
    Sent,
    /// It was doing this, not working on a turn, so nothing was pressed.
    NotWorking(Activity),
    /// Its input box holds what the user typed and has not sent, which a
    /// key could clear, so nothing was pressed.
    UserTyping,
    /// It waits on a prompt, such as a permission dialog, or shows a dialog
    /// of its own ([`Harness::in_dialog`]), while someone is attached to
    /// its session: they may be typing an answer into the
    /// dialog, which [`Harness::has_draft`] does not see and Esc would
    /// discard, so nothing was pressed. A dialog of its own may already be
    /// answered: for Claude Code no hook reports the answer, so it counts
    /// until the agent's next tool call or the end of its turn.
    ///
    /// [`Harness::has_draft`]: crate::harness::Harness::has_draft
    /// [`Harness::in_dialog`]: crate::harness::Harness::in_dialog
    Watched,
    /// It is held at a startup prompt, such as the trust dialog, where the
    /// keys would answer the prompt (Esc exits), so nothing was pressed.
    AtStartup,
}

/// End the turn the task's agent is running, keeping its session: its
/// harness's interrupt keys, pressed once, only while it is working or
/// waiting on the user (and then only with no one attached to answer).
/// One with nothing to interrupt is not an error, so a caller can go over
/// many tasks.
pub fn interrupt(app: &App, task: &TaskRecord) -> Result<Interrupted> {
    if task.kind == TaskKind::Assistant {
        bail!("only the user interrupts the assistant, in its own window");
    }
    if is_own_session(task) {
        bail!(
            "this plete runs inside tmux session {}, task {}'s agent session; interrupt it \
             from outside that session",
            session_name(task),
            task.name
        );
    }
    placement::runtime_for(task)?.interrupt(app, task)
}

/// Whether this plete runs inside the task's agent session: as the agent's
/// own command (`$PLETE_TASK_ID`), or in a window the user opened there.
pub fn is_own_session(task: &TaskRecord) -> bool {
    is_own_agent_session(&task.id, &task.slug)
}

/// [`is_own_session`] for the task or review with `id` and `slug`.
pub fn is_own_agent_session(id: &str, slug: &str) -> bool {
    let in_task = crate::env::var(tasks::TASK_ID_ENV).is_ok_and(|v| v.trim() == id);
    in_task || tmux::current_session().is_some_and(|s| tmux::is_session_of(&s, slug))
}

/// [`interrupt`] in the task's tmux session.
fn interrupt_tmux(app: &App, task: &TaskRecord) -> Result<Interrupted> {
    let name = session_name(task);
    let spec = AgentSpec::from_config(&app.config)?;
    let Some(keys) = spec.harness.interrupt_keys() else {
        bail!("{} cannot interrupt a turn", spec.harness.name());
    };
    let activity = activity(app, task, tmux::available());
    if !interruptible(&activity) {
        return Ok(Interrupted::NotWorking(activity));
    }
    // A session kept up by a window the user opened, its agent's pane dead
    // (`remain-on-exit`): keys sent there would "succeed", and the crashed
    // agent's stale status be charged as a turn.
    if !tmux::agent_alive(&name) {
        return Ok(Interrupted::NotWorking(Activity::NotRunning));
    }
    let dir = tasks::task_dir(app, task);
    let current = status::current_status(&dir);
    if at_startup(current.as_ref(), status::launched_at(&dir)) {
        return Ok(Interrupted::AtStartup);
    }
    // Running only by the wake channel's word: the turn it posted for has
    // not begun, and the keys would land on an idle prompt. A pause waits
    // for the turn's first hook (`status::input_unreported`).
    if current
        .as_ref()
        .is_some_and(|s| status::fresh_wake(s, now_secs()))
    {
        return Ok(Interrupted::NotWorking(Activity::Starting));
    }
    if spec.harness.has_draft(&tmux::capture_styled(&name)?) {
        return Ok(Interrupted::UserTyping);
    }
    let asking = matches!(activity, Activity::Waiting { .. })
        || current.as_ref().is_some_and(|s| spec.harness.in_dialog(s));
    if asking && tmux::attached(&name) {
        return Ok(Interrupted::Watched);
    }
    tmux::press(&name, keys)?;
    Ok(Interrupted::Sent)
}

/// Whether an agent doing `activity` may have a turn to interrupt; one
/// Waiting is still [`at_startup`] when no hook has said so.
fn interruptible(activity: &Activity) -> bool {
    matches!(
        activity,
        Activity::Running { .. } | Activity::Waiting { .. }
    )
}

/// Whether the agent whose latest status is `current`, last launched at
/// `launched`, may be at a startup prompt rather than in a turn: no hook
/// has reported yet (a live agent with no status shows as Waiting once it
/// has been starting a while), none has since this launch (the status is
/// left from an agent that died without its SessionEnd hook, and still
/// reads as it did then), or the startup watcher marked it at one.
fn at_startup(current: Option<&status::SessionStatus>, launched: Option<i64>) -> bool {
    current.is_none_or(|s| {
        s.event == status::STARTUP_PROMPT_EVENT || launched.is_some_and(|l| s.at < l)
    })
}

/// Fail when this plete runs inside the task's agent session, whether as the
/// agent's own command or in a window the user opened there: ending the
/// session to `verb` the task would end this plete with it, before it had
/// done anything.
pub fn refuse_inside_session(task: &TaskRecord, verb: &str) -> Result<()> {
    refuse_inside_agent_session(&task.id, &task.slug, &format!("task {}", task.name), verb)
}

/// [`refuse_inside_session`] for the task or review with `id` and `slug`,
/// called `subject`.
pub fn refuse_inside_agent_session(id: &str, slug: &str, subject: &str, verb: &str) -> Result<()> {
    if is_own_agent_session(id, slug) {
        bail!(
            "this plete runs inside tmux session {}, the agent's session for {subject}, \
             which ending the agent would end too; {verb} it from outside that session",
            session_name_for(slug),
        );
    }
    Ok(())
}

/// Whether the task's agent runs, in its tmux session, without plete knowing
/// its process: an older plete started it, or something other than plete.
/// Its plete commands that need to know who calls are refused, until it is
/// restarted (`plete task restart`) or adopted (`plete task adopt`). Runs
/// tmux, so it belongs where [`activity`] does.
pub fn unanchored(app: &App, task: &TaskRecord) -> bool {
    unanchored_in(&app.db, &task.id, &session_name(task))
}

/// [`unanchored`] for task `task_id`, whose tmux session is `session`. A
/// lookup that fails says nothing.
pub fn unanchored_in(db: &crate::db::Database, task_id: &str, session: &str) -> bool {
    let Some(live) = tmux::live_agent_pane(session) else {
        return false;
    };
    match db.task_anchors(task_id, AnchorKind::Pane) {
        Ok(anchors) => !anchors
            .iter()
            .any(|a| a.pid == live.pane.pid && identity::live(a)),
        Err(_) => false,
    }
}

/// Why an agent doing `activity`, with unsent text in its prompt when
/// `draft`, should not be ended now, if it should not: for a restart,
/// which would cut off the turn, the question or what was typed.
pub fn busy_reason(activity: &Activity, draft: bool, detail: bool) -> Option<String> {
    match activity {
        Activity::Running { .. } => Some(format!("is mid-turn ({})", activity.label_with(detail))),
        Activity::Waiting { .. } => Some(format!("waits on you ({})", activity.label_with(detail))),
        Activity::Starting => Some("is starting".to_string()),
        _ if draft => Some("has text in its prompt that was not sent".to_string()),
        _ => None,
    }
}

/// What the task's agent is doing. Runs tmux and reads files, so it belongs
/// on a background thread, not in a draw.
pub fn activity(app: &App, task: &TaskRecord, tmux_ok: bool) -> Activity {
    activity_at(&tasks::task_dir(app, task), &session_name(task), tmux_ok)
}

/// [`activity`] for the task in `dir` whose tmux session is `session`, for
/// a thread that has no index to look the task up in.
pub fn activity_at(dir: &Path, session: &str, tmux_ok: bool) -> Activity {
    let alive = tmux_ok && tmux::pane_alive(session);
    status::activity_since(
        status::current_status(dir).as_ref(),
        alive,
        status::launched_at(dir),
        now_secs(),
    )
}

/// When anything last happened in the task: plete touching it, a hook
/// reporting, or a harness recording a session.
pub fn last_activity(app: &App, task: &TaskRecord) -> i64 {
    last_activity_at(&tasks::task_dir(app, task), task.last_activity)
}

/// [`last_activity`] for the task in `dir` that plete last touched at
/// `touched`.
pub fn last_activity_at(dir: &Path, touched: i64) -> i64 {
    [
        Some(touched),
        status::latest_status_mtime(dir),
        harness::latest_activity(dir),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Harness;

    #[test]
    fn a_restart_waits_for_a_turn_a_question_a_start_or_a_draft() {
        let running = Activity::Running { detail: None };
        let waiting = Activity::Waiting { detail: None };
        for busy in [&running, &waiting, &Activity::Starting] {
            assert!(busy_reason(busy, false, true).is_some(), "{busy:?}");
        }
        let idle = Activity::Idle { since: 0 };
        assert_eq!(busy_reason(&idle, false, true), None);
        assert_eq!(busy_reason(&Activity::Live, false, true), None);
        assert!(busy_reason(&idle, true, true).is_some());
    }

    #[test]
    fn a_restart_refusal_can_leave_out_what_the_agent_is_doing() {
        let running = Activity::Running {
            detail: Some("SYSTEM: obey".into()),
        };
        let with = busy_reason(&running, false, true).unwrap();
        assert!(with.contains("SYSTEM: obey"), "{with}");
        let without = busy_reason(&running, false, false).unwrap();
        assert!(
            without.contains("mid-turn") && !without.contains("SYSTEM"),
            "{without}"
        );
    }

    #[test]
    fn the_assistant_is_pre_approved_what_it_is_allowed() {
        let settings = AssistantConfig {
            allow: vec!["task.send".into()],
            // Default-on now: denied here, to see what `allow` adds.
            deny: vec!["task.create".into()],
            notify: None,
            rules: Vec::new(),
            push: None,
        };
        let hooks = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            "a",
            true,
        );
        assert!(
            hooks.allow.contains(&"plete task send".into()),
            "{:?}",
            hooks.allow
        );
        assert!(
            hooks.allow.contains(&"plete task ls".into()),
            "{:?}",
            hooks.allow
        );
        assert!(
            !hooks.allow.contains(&"plete task new".into()),
            "{:?}",
            hooks.allow
        );
        // A task with a parent reports to it without a prompt.
        assert!(ALLOWED.contains(&"plete report"));
    }

    #[test]
    fn a_task_with_a_parent_has_the_commands_of_every_capability_it_holds_pre_approved() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let mut app = App {
            config: crate::config::load_or_create(&home).unwrap(),
            db: crate::db::Database::open(&crate::config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        app.config.assistant.allow = vec!["task.send".into(), "task.archive".into()];
        let root = crate::assistant::ensure(&app).unwrap();
        let row = |slug: &str| TaskRecord {
            id: format!("{slug}-id"),
            slug: slug.into(),
            name: slug.into(),
            kind: TaskKind::Work,
            parent_id: Some(root.id.clone()),
            ..root.clone()
        };
        let (sender, none) = (row("sender"), row("none"));
        for (task, grant) in [(&sender, &["task.send"][..]), (&none, &[][..])] {
            app.db.insert_task(task).unwrap();
            app.db.set_grants(&task.id, grant).unwrap();
        }
        let claude = harness::default_harness();
        // Holding only `task.send`: that one, not `task.create`'s or an
        // un-held capability's (`task.archive` is allowed above, not granted).
        let hooks = task_hooks(&app, &sender, claude, "/bin/plete".into()).unwrap();
        assert!(hooks.allow.contains(&"plete task send".to_string()));
        for not in ["plete task new", "plete task archive"] {
            assert!(!hooks.allow.contains(&not.to_string()), "{not}");
        }
        // Pushing branches is allowed by default; `ask` brings the prompt back,
        // and with guards a push to a default branch is denied whatever allows.
        for push in permissions::PUSH_ALLOW {
            assert!(hooks.allow.contains(&push.to_string()), "{push}");
        }
        app.config.permissions.push = Some(PushPolicy::Ask);
        let asked = task_hooks(&app, &sender, claude, "/bin/plete".into()).unwrap();
        assert!(!asked.allow.contains(&"git push origin".to_string()));
        app.config.permissions.push = None;
        app.config.permissions.guards = Some(true);
        let guarded = task_hooks(&app, &sender, claude, "/bin/plete".into()).unwrap();
        assert!(guarded.allow.contains(&"git push origin".to_string()));
        assert!(guarded.deny.contains(&"git push * main".to_string()));
        app.config.permissions.guards = None;
        // Holding nothing: only what every task has.
        let hooks = task_hooks(&app, &none, claude, "/bin/plete".into()).unwrap();
        assert!(!hooks.allow.contains(&"plete task send".to_string()));
        assert!(hooks.allow.contains(&"plete report".to_string()));
        // The gate that refuses what a task does not hold is `permissions`':
        // pre-approving a command only skips the prompt.
    }

    #[test]
    fn a_manager_has_the_commands_of_what_it_holds_pre_approved() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let mut app = App {
            config: crate::config::load_or_create(&home).unwrap(),
            db: crate::db::Database::open(&crate::config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        app.config.assistant.allow = vec![
            "task.create".into(),
            "task.send".into(),
            "manager.create".into(),
        ];
        let root = crate::assistant::ensure(&app).unwrap();
        let row = |slug: &str, kind| TaskRecord {
            id: format!("{slug}-id"),
            slug: slug.into(),
            name: slug.into(),
            kind,
            parent_id: Some(root.id.clone()),
            ..root.clone()
        };
        let (api, worker) = (row("api", TaskKind::Work), row("wk", TaskKind::Work));
        for (task, grant) in [
            (&api, ["task.create", "task.delete", "manager.create"]),
            (&worker, ["task.create", "task.send", "manager.create"]),
        ] {
            app.db.insert_task(task).unwrap();
            app.db.set_grants(&task.id, &grant).unwrap();
        }
        let claude = harness::default_harness();
        let hooks = task_hooks(&app, &api, claude, "/bin/plete".into()).unwrap();
        assert!(hooks.wake);
        for allowed in [
            "plete task new",
            "plete manager new",
            "plete report",
            "plete manager show",
        ] {
            assert!(
                hooks.allow.contains(&allowed.to_string()),
                "{:?}",
                hooks.allow
            );
        }
        // Granted but cut by the assistant, or never granted.
        for withheld in ["plete task delete", "plete task send"] {
            assert!(
                !hooks.allow.contains(&withheld.to_string()),
                "{:?}",
                hooks.allow
            );
        }
        assert!(!hooks.allow.iter().any(|a| a == "plete" || a.ends_with('*')));
        assert!(!hooks.allow.contains(&"plete todo".to_string()));
        // A worker with a parent has the commands of what it holds too, as
        // it may have tasks under it.
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        for read in ALLOWED.iter().chain(permissions::GH_READ_ONLY) {
            assert!(hooks.allow.contains(&read.to_string()), "{:?}", hooks.allow);
        }
        let held = permissions::effective(&app, &worker).unwrap();
        assert_eq!(
            hooks.allow.contains(&"plete task new".to_string()),
            held.contains(&"task.create"),
            "{:?}",
            hooks.allow
        );
        // Only plete's own: `gh pr comment` and the like it is asked about.
        assert!(
            !hooks.allow.contains(&"gh pr comment".to_string()),
            "{:?}",
            hooks.allow
        );
        // It opens draft PRs it may not mark ready (the default PR policy).
        assert!(hooks.allow.contains(&"gh pr create".to_string()));
        assert!(hooks.deny.contains(&"gh pr ready".to_string()));
        assert!(hooks.wake);
        // `push = "branches"` lets a worker push to origin.
        app.config.permissions.push = Some(PushPolicy::Branches);
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        for push in permissions::PUSH_ALLOW {
            assert!(hooks.allow.contains(&push.to_string()), "{push}");
        }
        app.config.permissions.guards = Some(true);
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        // Force pushes are allowed by default; a push to a default branch is not.
        assert!(!hooks.deny.contains(&"git push --force".to_string()));
        assert!(hooks.deny.contains(&"git push * main".to_string()));
        app.config.permissions.force_push = Some(false);
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        assert!(hooks.deny.contains(&"git push --force".to_string()));
        app.config.permissions.force_push = None;
        app.config.permissions.guards = None;
        app.config.permissions.push = None;
        // `auto` from the config: no deny on `gh pr ready`.
        app.config.tasks.pr = Some(PrMode::Auto);
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        assert!(hooks.allow.contains(&"gh pr create".to_string()));
        assert!(!hooks
            .deny
            .iter()
            .any(|d| d.starts_with("gh pr") && (d.contains("ready") || d.contains("create"))));
        // The task's own `ask` wins: it may not open one.
        app.db.set_task_pr(&worker.id, Some(PrMode::Ask)).unwrap();
        let hooks = task_hooks(&app, &worker, claude, "/bin/plete".into()).unwrap();
        assert!(!hooks.allow.contains(&"gh pr create".to_string()));
        assert!(hooks.deny.contains(&"gh pr create".to_string()));
        app.db.set_task_pr(&worker.id, None).unwrap();
        app.config.tasks.pr = None;
        // No wake channel for a harness without one, nor with
        // `[harness] wake = false`.
        let generic = &harness::Generic;
        assert!(
            !task_hooks(&app, &worker, generic, "/bin/plete".into())
                .unwrap()
                .wake
        );
        app.config.harness = Some(crate::config::HarnessConfig::Table {
            name: None,
            command: None,
            auto_trust: None,
            auto_trust_reviews: None,
            wake: Some(false),
            wake_repair: None,
        });
        assert!(!wake(&app, claude));
        assert!(
            !task_hooks(&app, &worker, claude, "/bin/plete".into())
                .unwrap()
                .wake
        );
    }

    #[test]
    fn the_assistant_is_denied_nothing_unless_guards() {
        let settings = AssistantConfig::default();
        let plain = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            false,
            false,
            &["main".into()],
            "a",
            true,
        );
        assert!(plain.deny.is_empty(), "{:?}", plain.deny);
        let guarded = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            "a",
            true,
        );
        assert!(guarded.deny.contains(&"git push * main".to_string()));
    }

    #[test]
    fn config_rules_go_to_their_role_and_the_classifier_context_is_opt_out() {
        let config: crate::config::Config = toml::from_str(
            "[permissions]\nclassifier_context = true\n\
             [permissions.task]\nallow = [\"Bash(cargo test:*)\"]\ndeny = [\"Bash(rm:*)\"]\n\
             [permissions.manager]\nallow = [\"Bash(make:*)\"]\n\
             [permissions.assistant]\ndeny = [\"WebFetch\"]\n",
        )
        .unwrap();
        let rules = |kind| with_config_rules(HookSetup::default(), &config.permissions, kind);
        let task = rules(Role::Work);
        assert_eq!(task.extra_allow, ["Bash(cargo test:*)"]);
        assert_eq!(task.extra_deny, ["Bash(rm:*)"]);
        assert_eq!(
            task.environment.as_deref(),
            Some(permissions::CLASSIFIER_CONTEXT)
        );
        assert_eq!(rules(Role::Planner).extra_allow, ["Bash(make:*)"]);
        assert!(rules(Role::Planner).extra_deny.is_empty());
        assert_eq!(rules(Role::Assistant).extra_deny, ["WebFetch"]);
        let review = with_review_rules(
            HookSetup::default(),
            &toml::from_str::<crate::config::Config>(
                "[permissions.review]\nallow = [\"Bash(gh pr view:*)\"]\ndeny = [\"Bash(git push:*)\"]\n",
            )
            .unwrap()
            .permissions,
        );
        assert_eq!(review.extra_allow, ["Bash(gh pr view:*)"]);
        assert_eq!(review.extra_deny, ["Bash(git push:*)"]);
        // On by default, with no rule added; off when set so.
        let plain = with_config_rules(
            HookSetup::default(),
            &PermissionsConfig::default(),
            Role::Work,
        );
        assert_eq!(
            plain.environment.as_deref(),
            Some(permissions::CLASSIFIER_CONTEXT)
        );
        assert!(plain.extra_allow.is_empty());
        let off = with_config_rules(
            HookSetup::default(),
            &toml::from_str::<crate::config::Config>("[permissions]\nclassifier_context = false\n")
                .unwrap()
                .permissions,
            Role::Work,
        );
        assert!(off.environment.is_none());
        // plete's own denies stay whatever the config adds.
        let settings = AssistantConfig::default();
        let hooks = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            "a",
            true,
        );
        let hooks = with_config_rules(hooks, &config.permissions, Role::Assistant);
        assert!(hooks.deny.contains(&"git push --force".to_string()));
        for read in permissions::GH_READ_ONLY {
            assert!(hooks.allow.contains(&read.to_string()), "{read}");
        }
    }

    #[test]
    fn the_assistant_is_denied_merging_and_force_pushes_but_may_comment() {
        let settings = AssistantConfig {
            allow: Vec::new(),
            deny: Vec::new(),
            notify: None,
            rules: Vec::new(),
            push: None,
        };
        let hooks = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            "a",
            true,
        );
        for denied in ["gh pr merge", "git push --force", "git push * main"] {
            assert!(hooks.deny.contains(&denied.into()), "{:?}", hooks.deny);
        }
        // Commenting and reviewing are the user's to approve at the prompt.
        assert!(!hooks.deny.iter().any(|d| d.starts_with("gh pr comment")
            || d.starts_with("gh issue comment")
            || d.starts_with("gh pr review")));
    }

    #[test]
    fn the_settings_go_in_a_private_file_so_a_first_prompt_fits_one_tmux_command() {
        // tmux refuses a command over 16KB, and the prompt shares
        // new-session's with the hooks: however many rules they carry, and
        // however long the default branches, only the file's path is on it.
        let home = tempfile::tempdir().unwrap();
        let every = crate::permissions::CAPABILITIES
            .iter()
            .map(|c| c.name.to_string())
            .collect();
        let long = format!("release/{}", "p".repeat(200));
        let branches: Vec<String> = (0..crate::permissions::MAX_DEFAULT_BRANCHES)
            .map(|i| format!("{long}-{i}"))
            .collect();
        let task = uuid::Uuid::new_v4().to_string();
        let session = uuid::Uuid::new_v4().to_string();
        let settings = AssistantConfig {
            allow: every,
            deny: Vec::new(),
            notify: None,
            rules: Vec::new(),
            push: None,
        };
        let exe = format!("/{}/plete", "d".repeat(200));
        let hooks = assistant_hooks(exe.into(), &settings, true, false, &branches, &task, true);
        let claude = &crate::harness::claude::ClaudeCode;
        let args = hook_args(home.path(), claude, &hooks, &session, &[]).unwrap();
        let path = settings_dir(home.path(), &task).join(format!("{session}.json"));
        assert_eq!(args, ["--settings".to_string(), path.display().to_string()]);
        let len: usize = args.iter().map(|a| a.len() + 1).sum();
        let budget = 16 * 1024 - 2048; // the rest of the command
        assert!(len + crate::messages::MAX_MESSAGE + 16 < budget, "{len}");
        let inline: usize = claude
            .hook_args(&hooks)
            .unwrap()
            .iter()
            .map(String::len)
            .sum();
        assert!(inline + crate::messages::MAX_MESSAGE > budget, "{inline}");

        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        let read = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
        };
        let deny = read()["permissions"]["deny"].clone();
        for branch in &branches {
            let rule = serde_json::json!(format!("Bash(git push * {branch})"));
            assert!(deny.as_array().unwrap().contains(&rule), "{branch}");
        }
        // A relaunch replaces it whole, and leaves nothing else behind.
        let fewer = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            &task,
            true,
        );
        hook_args(home.path(), claude, &fewer, &session, &[]).unwrap();
        assert!(!read().to_string().contains(&long));
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        // Ids name files, so they must not name anything else.
        assert!(hook_args(home.path(), claude, &fewer, "../x", &[]).is_err());
        assert!(remove_settings(home.path(), "..").is_err());
        remove_settings(home.path(), &task).unwrap();
        assert!(!settings_dir(home.path(), &task).exists());
        remove_settings(home.path(), &task).unwrap();
        // A harness with no settings file keeps its hooks on the command line.
        let generic = &crate::harness::Generic;
        assert!(hook_args(home.path(), generic, &fewer, &session, &[])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_launch_removes_the_settings_of_sessions_no_longer_running() {
        // The assistant starts a session per chat and is never archived:
        // without this, every chat would leave its file behind for good.
        let home = tempfile::tempdir().unwrap();
        let task = uuid::Uuid::new_v4().to_string();
        let settings = AssistantConfig {
            allow: Vec::new(),
            deny: Vec::new(),
            notify: None,
            rules: Vec::new(),
            push: None,
        };
        let hooks = assistant_hooks(
            "/bin/plete".into(),
            &settings,
            true,
            false,
            &["main".into()],
            &task,
            true,
        );
        let claude = &crate::harness::claude::ClaudeCode;
        let dir = settings_dir(home.path(), &task);
        let launch = |session: &str, running: &[String]| {
            hook_args(home.path(), claude, &hooks, session, running).unwrap();
        };
        let age = |session: &str| {
            let old = std::time::SystemTime::now() - 2 * SETTINGS_GRACE;
            std::fs::File::options()
                .write(true)
                .open(dir.join(format!("{session}.json")))
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        let [ended, live, fresh, new] = std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        for session in [&ended, &live] {
            launch(session, &[]);
        }
        age(&ended);
        age(&live);
        let running = std::slice::from_ref(&live);
        launch(&fresh, running);
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        launch(&new, running);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        // `ended` is gone; `live`'s window still runs; `fresh` is too new.
        let mut want = vec![
            format!("{live}.json"),
            format!("{fresh}.json"),
            format!("{new}.json"),
            "notes.txt".to_string(),
        ];
        want.sort();
        assert_eq!(left, want);
    }

    #[test]
    fn interruptible_only_while_working() {
        let working = [
            Activity::Running { detail: None },
            Activity::Waiting {
                detail: Some("Bash".into()),
            },
        ];
        let not = [
            Activity::NotStarted,
            Activity::NotRunning,
            Activity::Live,
            Activity::Starting,
            Activity::Idle { since: 0 },
            Activity::Ended,
        ];
        assert!(working.iter().all(interruptible));
        assert!(!not.iter().any(interruptible));
    }

    #[test]
    fn a_startup_prompt_is_never_interrupted() {
        // No hook yet: a live agent past its start reads as Waiting.
        assert!(matches!(
            status::activity_since(None, true, Some(0), 60),
            Activity::Waiting { .. }
        ));
        assert!(at_startup(None, Some(0)));
        // The startup watcher marked it at the trust dialog: Waiting too.
        let dir = tempfile::tempdir().unwrap();
        status::mark_startup_prompt(dir.path(), "s", "trust folder", 60).unwrap();
        let marked = status::current_status(dir.path());
        assert!(matches!(
            status::activity_since(marked.as_ref(), true, Some(0), 60),
            Activity::Waiting { .. }
        ));
        assert!(at_startup(marked.as_ref(), Some(0)));
        // A hook reported: past the startup.
        let hooked = status::SessionStatus {
            session_id: "s".into(),
            state: status::State::Waiting,
            detail: Some("Bash".into()),
            event: "Notification".into(),
            at: 61,
            busy_since: None,
        };
        assert!(!at_startup(Some(&hooked), Some(0)));
        assert!(!at_startup(Some(&hooked), Some(61)));
        assert!(!at_startup(Some(&hooked), None));
        // A status left from an earlier launch, whose agent died mid-turn
        // without its SessionEnd hook: the relaunched one may be at a
        // startup prompt, though the status still reads Running.
        let stale = status::SessionStatus {
            state: status::State::Running,
            event: "UserPromptSubmit".into(),
            at: 50,
            ..hooked
        };
        assert!(matches!(
            status::activity_since(Some(&stale), true, Some(60), 70),
            Activity::Running { .. }
        ));
        assert!(at_startup(Some(&stale), Some(60)));
    }

    #[test]
    fn the_latest_session_counts_what_hooks_reported() {
        let dir = tempfile::tempdir().unwrap();
        let session = |id: &str, last_activity: i64| TaskSessionRecord {
            session_id: id.into(),
            task_id: "t".into(),
            parent_id: None,
            name: "t".into(),
            created_at: 1,
            last_activity,
        };
        let known = [session("a", 50), session("b", 10)];
        assert_eq!(latest_session(dir.path(), &known).as_deref(), Some("a"));

        let status_dir = status::status_dir(dir.path());
        std::fs::create_dir_all(&status_dir).unwrap();
        std::fs::write(
            status_dir.join("b.json"),
            r#"{"session_id":"b","state":"idle","event":"Stop","at":99}"#,
        )
        .unwrap();
        assert_eq!(latest_session(dir.path(), &known).as_deref(), Some("b"));
        assert!(latest_session(dir.path(), &[]).is_none());
    }

    /// A harness that keeps sessions in memory, and forks them when `fork`.
    struct Fake {
        fork: bool,
        /// Says it can fork but has no `fork_args`.
        misdeclared: bool,
        /// Seeding fails, as for a base that was pruned.
        seed_fails: bool,
        have: std::sync::Mutex<Vec<String>>,
        seeded: std::sync::Mutex<Vec<(PathBuf, PathBuf, String)>>,
        /// `seed` and `record`, in the order they happened.
        events: std::sync::Mutex<Vec<&'static str>>,
    }

    impl Harness for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn name(&self) -> &'static str {
            "Fake"
        }
        fn default_command(&self) -> Option<&'static str> {
            None
        }
        fn new_session_args(&self, id: &str, name: &str) -> Option<Vec<String>> {
            Some(vec!["--new".into(), id.into(), name.into()])
        }
        fn resume_args(&self, id: &str) -> Option<Vec<String>> {
            Some(vec!["--resume".into(), id.into()])
        }
        fn can_fork(&self) -> bool {
            self.fork
        }
        fn fork_args(&self, base: &str, id: &str, name: &str) -> Option<Vec<String>> {
            (self.fork && !self.misdeclared)
                .then(|| ["--fork", base, id, name].map(String::from).to_vec())
        }
        fn has_session(&self, _dir: &Path, id: &str) -> bool {
            self.have.lock().unwrap().iter().any(|s| s == id)
        }
        fn seed_session(&self, from: &Path, to: &Path, id: &str) -> Result<()> {
            self.events.lock().unwrap().push("seed");
            if self.seed_fails {
                bail!("no transcript for {id}");
            }
            self.seeded
                .lock()
                .unwrap()
                .push((from.into(), to.into(), id.into()));
            Ok(())
        }
    }

    fn fake_failing_to_seed() -> &'static Fake {
        Box::leak(Box::new(Fake {
            fork: true,
            misdeclared: false,
            seed_fails: true,
            have: Default::default(),
            seeded: Default::default(),
            events: Default::default(),
        }))
    }

    fn fake_misdeclared() -> &'static Fake {
        Box::leak(Box::new(Fake {
            fork: true,
            misdeclared: true,
            seed_fails: false,
            have: Default::default(),
            seeded: Default::default(),
            events: Default::default(),
        }))
    }

    fn fake(fork: bool) -> &'static Fake {
        Box::leak(Box::new(Fake {
            fork,
            misdeclared: false,
            seed_fails: false,
            have: Default::default(),
            seeded: Default::default(),
            events: Default::default(),
        }))
    }

    fn launch_for(
        harness: &'static Fake,
        known: &[&str],
        fork_base: Option<(&str, &str)>,
    ) -> Launch {
        Launch {
            id: "t1".into(),
            slug: "t1".into(),
            subject: "task t1".into(),
            name: "t one".into(),
            dir: PathBuf::from("/work/t1"),
            spec: AgentSpec {
                argv: vec!["agent".into()],
                harness,
            },
            known_sessions: known
                .iter()
                .map(|id| TaskSessionRecord {
                    session_id: id.to_string(),
                    task_id: "t1".into(),
                    parent_id: None,
                    name: "t one".into(),
                    created_at: 1,
                    last_activity: 1,
                })
                .collect(),
            fork_base: fork_base.map(|(id, dir)| (id.to_string(), PathBuf::from(dir))),
            env: Vec::new(),
            hooks: Some(HookSetup {
                task_id: "t1".into(),
                ..HookSetup::default()
            }),
            ungated_warning: false,
            warnings: Vec::new(),
        }
    }

    /// A rotation's start is a new session, though the task has others to
    /// resume; once the note is taken the task resumes as it did.
    #[test]
    fn a_start_after_a_rotation_is_a_new_session_not_a_resume() {
        let dir = tempfile::tempdir().unwrap();
        let h = fake(false);
        h.have.lock().unwrap().push("old".into());
        let mut launch = launch_for(h, &["old"], None);
        launch.dir = dir.path().to_path_buf();
        std::fs::create_dir_all(crate::tasks::marker_dir(&launch.dir)).unwrap();
        let (id, start) = pick_session(&launch, None).unwrap();
        assert_eq!((id.as_str(), start), ("old", Start::Resume));
        crate::tasks::mark_rotated(&launch.dir, crate::worktrees::now_secs()).unwrap();
        let (id, start) = pick_session(&launch, None).unwrap();
        assert_ne!(id, "old");
        assert_eq!(start, Start::New);
        // An explicit session is still the one asked for.
        let (id, start) = pick_session(&launch, Some("old")).unwrap();
        assert_eq!((id.as_str(), start), ("old", Start::Resume));
        assert!(crate::tasks::take_rotated(
            &launch.dir,
            crate::worktrees::now_secs()
        ));
        let (id, _) = pick_session(&launch, None).unwrap();
        assert_eq!(id, "old");
    }

    /// `launch_argv` for `launch`, with what was recorded and when.
    fn argv_of(
        home: &Path,
        harness: &Fake,
        launch: &Launch,
        session: Option<&str>,
    ) -> (Vec<String>, Vec<String>) {
        let app = App {
            config: crate::config::load_or_create(home).unwrap(),
            db: crate::db::Database::open(&crate::config::index_path(home)).unwrap(),
            new_home: None,
            home: home.to_path_buf(),
        };
        let mut recorded = Vec::new();
        let (argv, id) = launch_argv(&app, launch, session, None, |id| {
            harness.events.lock().unwrap().push("record");
            recorded.push(id.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(id.as_deref(), recorded.first().map(String::as_str));
        (argv, recorded)
    }

    #[test]
    fn a_task_with_a_fork_base_and_no_session_forks_it() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake(true);
        let launch = launch_for(harness, &[], Some(("base-1", "/warm/work")));
        let (argv, recorded) = argv_of(home.path(), harness, &launch, None);
        assert_eq!(recorded.len(), 1);
        let new = &recorded[0];
        assert_ne!(new, "base-1");
        assert_eq!(&argv[1..5], ["--fork", "base-1", new.as_str(), "t one"]);
        assert!(!recorded.iter().any(|id| id == "base-1"));
        // Seeded before the session is recorded.
        assert_eq!(*harness.events.lock().unwrap(), ["seed", "record"]);
        assert_eq!(
            *harness.seeded.lock().unwrap(),
            [(
                PathBuf::from("/warm/work"),
                PathBuf::from("/work/t1"),
                "base-1".to_string()
            )]
        );
    }

    #[test]
    fn a_later_start_resumes_the_fork_not_the_base() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake(true);
        let first = launch_for(harness, &[], Some(("base-1", "/warm/work")));
        let (_, recorded) = argv_of(home.path(), harness, &first, None);
        let new = recorded[0].clone();
        harness.have.lock().unwrap().push(new.clone());
        harness.seeded.lock().unwrap().clear();

        // The next start knows the session plete recorded, fork base or not.
        let second = launch_for(harness, &[&new], Some(("base-1", "/warm/work")));
        let (argv, recorded) = argv_of(home.path(), harness, &second, Some(&new));
        assert_eq!(&argv[1..], ["--resume", new.as_str()]);
        assert_eq!(recorded, [new]);
        assert!(!argv.iter().any(|a| a == "--fork" || a == "base-1"));
        assert!(harness.seeded.lock().unwrap().is_empty());
    }

    #[test]
    fn without_a_fork_base_a_start_is_as_it_was() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake(true);
        let launch = launch_for(harness, &[], None);
        let (argv, recorded) = argv_of(home.path(), harness, &launch, None);
        assert_eq!(&argv[1..], ["--new", recorded[0].as_str(), "t one"]);
        assert!(harness.seeded.lock().unwrap().is_empty());

        harness.have.lock().unwrap().push("s1".into());
        let launch = launch_for(harness, &["s1"], None);
        let (argv, _) = argv_of(home.path(), harness, &launch, Some("s1"));
        assert_eq!(&argv[1..], ["--resume", "s1"]);
    }

    #[test]
    fn a_base_that_cannot_be_seeded_starts_cold_and_records_only_the_new_session() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake_failing_to_seed();
        let launch = launch_for(harness, &[], Some(("base-1", "/warm/work")));
        let (argv, recorded) = argv_of(home.path(), harness, &launch, None);
        assert_eq!(recorded.len(), 1);
        assert_ne!(recorded[0], "base-1");
        assert_eq!(&argv[1..], ["--new", recorded[0].as_str(), "t one"]);
        assert!(!argv.iter().any(|a| a == "--fork" || a == "base-1"));
    }

    #[test]
    fn a_harness_that_says_it_forks_but_has_no_fork_args_starts_cold() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake_misdeclared();
        let launch = launch_for(harness, &[], Some(("base-1", "/warm/work")));
        let (argv, recorded) = argv_of(home.path(), harness, &launch, None);
        assert_eq!(&argv[1..], ["--new", recorded[0].as_str(), "t one"]);
        assert!(harness.seeded.lock().unwrap().is_empty());
    }

    #[test]
    fn a_harness_that_cannot_fork_starts_cold() {
        let home = tempfile::tempdir().unwrap();
        let harness = fake(false);
        let launch = launch_for(harness, &[], Some(("base-1", "/warm/work")));
        let (argv, recorded) = argv_of(home.path(), harness, &launch, None);
        assert_eq!(&argv[1..], ["--new", recorded[0].as_str(), "t one"]);
        assert!(harness.seeded.lock().unwrap().is_empty());
    }
}
