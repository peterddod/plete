//! What the assistant may do, enforced by plete rather than by its prompt.
//!
//! The assistant's session runs with `PLETE_ASSISTANT=1`. Every plete command
//! it runs is classified here before it does anything: free (it only reads,
//! or is plete's own plumbing), interactive (it needs a person at a
//! terminal), or one that needs a capability. A capability is used only when
//! `[assistant] allow` in config.toml lists it; otherwise the command fails
//! with a message the assistant can pass on, so it asks the user instead.
//!
//! Each mutating action it is allowed is appended to
//! `$PLETE_HOME/assistant/actions.log` (one JSON object per line) and, unless
//! `[assistant] notify = false`, announced with a desktop notification.
//! Refusals are logged too, and an action that ran but did nothing is
//! logged as skipped and not announced.
//!
//! The agent of a task with a parent is bounded too: by its grant, cut by
//! every list above it ([`effective`]) and so by `[assistant] allow`, and to
//! the tasks in its reach ([`node_scope`]), reads included. Unless a
//! default or `--allow` narrowed it, its grant is every capability. What it
//! is allowed is logged to its own `actions.log`. A review's agent is
//! bounded like whoever asked for it, or read-only under `[review]
//! read_only`.
//!
//! Every command must be classified: [`gate`] matches them exhaustively, so a
//! new one does not compile until it says what it needs; one [`node_scope`]
//! leaves out is refused to a task with a parent.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::{
    AgentsCommands, AliasCommands, Commands, ManagerCommands, PrCommands, ProjectCommands,
    ReviewCommands, SetupCommands, TaskCommands, TreeCommands, WarmupCommands, WatchCommands,
    WorktreeArgs, WorktreeCommands,
};
use crate::config::NotifyLevel;
use crate::config::{self, ManagerPolicy};
use crate::context::App;
use crate::db::reviews::ReviewRecord;
use crate::db::tasks::{TaskKind, TaskRecord};
use crate::identity;
use crate::notify::{self, Event};
use crate::worktrees::now_secs;

/// Set in the assistant's session; anything but empty or `0` turns the
/// checks on.
pub const ASSISTANT_ENV: &str = "PLETE_ASSISTANT";

/// One thing the assistant can be allowed to do.
pub struct Capability {
    pub name: &'static str,
    /// What it lets the assistant do, to finish "the assistant may not …".
    pub about: &'static str,
    /// The command lines that use it, pre-approved in the assistant's
    /// harness when it is allowed.
    pub commands: &'static [&'static str],
    /// Commands outside plete that use it, as [`HookSetup::deny`] patterns:
    /// pre-approved for the assistant when it is allowed, and denied to a
    /// task with a parent that does not hold it.
    ///
    /// [`HookSetup::deny`]: crate::harness::HookSetup::deny
    pub external: &'static [&'static str],
}

pub const CAPABILITIES: &[Capability] = &[
    cap(
        "task.create",
        "create tasks",
        &["plete task new", "plete manager new"],
    ),
    cap("task.open", "start task agents", &["plete task open"]),
    cap(
        "task.send",
        "message and interrupt task agents",
        &["plete task send", "plete task interrupt"],
    ),
    cap("task.archive", "archive tasks", &["plete task archive"]),
    cap(
        "task.unarchive",
        "unarchive tasks",
        &["plete task unarchive"],
    ),
    cap("task.delete", "delete tasks", &["plete task delete"]),
    cap(
        "task.resync",
        "copy project files into tasks again, or move tasks to another project",
        &["plete task resync", "plete task project"],
    ),
    cap(
        "worktree.add",
        "add worktrees to tasks",
        &["plete worktree add"],
    ),
    cap(
        "worktree.rm",
        "remove worktrees from tasks",
        &["plete worktree rm"],
    ),
    cap(
        "review.start",
        "check pull requests out for review",
        &["plete review"],
    ),
    ext(
        "pr.comment",
        "comment on pull requests",
        &["gh pr comment", "gh issue comment"],
    ),
    ext(
        "pr.review",
        "submit pull request reviews",
        &["gh pr review"],
    ),
    ext(
        "issue.create",
        "create issues and sub-issues, and comment on or close them when archiving",
        &["gh issue create", "gh api *sub_issues*"],
    ),
    cap("pr.merge", "merge pull requests", &["plete pr merge"]),
    cap("project.read", "list projects", &["plete projects ls"]),
    cap("project.create", "make projects", &["plete projects new"]),
    cap("project.delete", "delete projects", &["plete projects rm"]),
    // Its files, not a command: the launch adds the project's docs folder
    // with edit rules for it ([`crate::projects::docs_line`]).
    cap("project.write", "write project docs", &[]),
    cap(
        "repo.clone",
        "clone repositories into the store",
        &["plete clone"],
    ),
    cap(
        "repo.import",
        "import repositories and work into plete",
        &["plete import"],
    ),
    cap("repo.sync", "fetch the store", &["plete sync"]),
    cap(
        "shell.install",
        "change your shell's startup files",
        &["plete install-shell"],
    ),
    cap(
        "watch.install",
        "install or remove the background GitHub watcher",
        &["plete watch install", "plete watch uninstall"],
    ),
    cap(
        "task.grant",
        "change what tasks under it may do and spend, or move them under another parent",
        &[
            "plete task grant",
            "plete task budget",
            "plete task parent",
            "plete manager grant",
            "plete manager budget",
        ],
    ),
    cap(
        "task.stop",
        "pause, resume and stop tasks under it",
        &[
            "plete task pause",
            "plete task resume",
            "plete task stop",
            "plete manager pause",
            "plete manager resume",
            "plete manager stop",
        ],
    ),
    // Used through `--interrupt` on `plete report` and `plete task send
    // assistant`, which check it themselves; never in a default grant.
    cap("assistant.interrupt", "interrupt the assistant", &[]),
    // Read-only, beyond the caller's own subtree: `task ls|tree|show|last|path|prs`,
    // `plete show` and `projects ls` ([`reads_all`]). Used by those commands
    // themselves, so no shell rule; named, never in a default grant.
    cap(
        "plete.read",
        "read all tasks, reports, PRs, projects and docs",
        &[],
    ),
];

const fn cap(
    name: &'static str,
    about: &'static str,
    commands: &'static [&'static str],
) -> Capability {
    Capability {
        name,
        about,
        commands,
        external: &[],
    }
}

/// A capability used through commands outside plete.
const fn ext(
    name: &'static str,
    about: &'static str,
    external: &'static [&'static str],
) -> Capability {
    Capability {
        name,
        about,
        commands: &[],
        external,
    }
}

/// What no agent plete gates may run, whatever it holds: rewriting a
/// branch's history, and merging other than through `plete pr merge` (which
/// runs `gh` from plete itself, not from the agent's shell). Patterns as for
/// [`HookSetup::deny`], anchored at the start of the command, so
/// `git -C . push -f`, `sh -c '…'` and aliases get past them: a lint
/// against mistakes, with branch protection as the real control.
///
/// `--force` is denied as a whole word, so `--force-with-lease` and
/// `--force-if-includes`, which refuse to drop commits the agent has not
/// seen, still run. Repository settings are out of reach too: `gh repo
/// edit`, `gh secret`, and deleting through the API.
///
/// [`HookSetup::deny`]: crate::harness::HookSetup::deny
const ALWAYS_DENY: &[&str] = &[
    "git push --force",
    "git push * --force",
    "git push -f",
    "git push * -f",
    "git push * +*",
    "git push --mirror",
    "git push * --mirror",
    "git push --all",
    "git push * --all",
    // `--branches` is git 2.46's name for `--all`.
    "git push --branches",
    "git push * --branches",
    "gh pr merge",
    // The REST endpoints end at `merge`/`merges`, followed by a space or
    // nothing, so `repos/acme/mergesort` or `docs/merges.md` still run.
    "gh api *pulls/*/merge",
    "gh api *repos/*/merges",
    "gh api *mergePullRequest*",
    "gh api *enablePullRequestAutoMerge*",
    "gh api *mergeBranch*",
    "gh api *enqueuePullRequest*",
    "curl *pulls/*/merge",
    "curl *repos/*/merges",
    "curl *mergePullRequest*",
    "curl *enablePullRequestAutoMerge*",
    "curl *mergeBranch*",
    "curl *enqueuePullRequest*",
    "gh repo edit",
    "gh secret",
    "gh api -X DELETE",
    "gh api * -X DELETE",
    "gh api -XDELETE",
    "gh api * -XDELETE",
    "gh api --method DELETE",
    "gh api * --method DELETE",
    "gh api --method=DELETE",
    "gh api * --method=DELETE",
];

/// The part of [`ALWAYS_DENY`] that is force-pushing, which `[permissions]
/// force_push = true` (the default) lets through. A force push to a default
/// branch stays denied by the per-branch patterns of [`denied_commands`].
const FORCE_DENY: &[&str] = &[
    "git push --force",
    "git push * --force",
    "git push -f",
    "git push * -f",
    "git push * +*",
];

/// `gh` commands that only read, pre-approved for tasks, managers and the
/// assistant.
pub const GH_READ_ONLY: &[&str] = &[
    "gh pr view",
    "gh pr checks",
    "gh pr diff",
    "gh run view",
    "gh run list",
    "gh pr list",
    "gh pr status",
    "gh issue view",
    "gh issue list",
    "gh repo view",
];

/// The pushes a work task makes without asking under `[permissions] push =
/// "branches"`: to `origin`, plain or with a lease. What [`ALWAYS_DENY`] and
/// the default branches deny stays denied, as a deny wins.
pub const PUSH_ALLOW: &[&str] = &[
    "git push origin",
    "git push -u origin",
    "git push --set-upstream origin",
    "git push --force-with-lease",
];

/// What the harness's auto-mode classifier is told an agent's routine work
/// is, under `[permissions] classifier_context`.
pub const CLASSIFIER_CONTEXT: &str = "This agent runs as a task of a local coding-agent \
manager: it works in git worktrees of its own under the task's directory. Pushing the task's own \
non-default branch, opening pull requests as its PR policy says, and running the manager's CLI \
to report or add worktrees are routine.";

/// What a review's agent is denied besides what a worker without a grant is:
/// pushing, and commenting on or reviewing a pull request through the API.
const REVIEW_DENY: &[&str] = &[
    "git push",
    "gh api *pulls/*/reviews*",
    "gh api *pulls/*/comments*",
    "gh api *issues/*/comments*",
    "gh api *addPullRequestReview*",
    "gh api *submitPullRequestReview*",
    "gh api *addComment*",
    "curl *pulls/*/reviews*",
    "curl *pulls/*/comments*",
    "curl *issues/*/comments*",
];

/// Default branches assumed whatever the index says.
const FALLBACK_BRANCHES: [&str; 2] = ["main", "master"];

/// The most default branches denied, `main` and `master` among them: each
/// costs three patterns, six rules in Claude Code's settings, which every
/// gated agent carries. Past this, the branches fewest repositories use are
/// left out.
pub const MAX_DEFAULT_BRANCHES: usize = 8;

/// Commands that only read, pre-approved whatever is allowed.
pub const READ_ONLY: &[&str] = &[
    "plete ls",
    "plete prs",
    "plete path",
    "plete task ls",
    "plete task path",
    "plete task prs",
    "plete task last",
    "plete task tree",
    "plete task show",
    "plete worktree ls",
    "plete worktree path",
    "plete manager ls",
    "plete manager show",
    "plete agents ls",
    "plete agents show",
    "plete notify",
    "plete search",
];

/// The assistant's own files, which it keeps through plete: pre-approved
/// too, and needing no capability. Refused to every task, a manager
/// included (M39).
pub const OWN: &[&str] = &["plete todo", "plete brief"];

pub fn capability(name: &str) -> Option<&'static Capability> {
    let name = match name {
        // Their names before any task could have tasks under it.
        "manager.create" => "task.create",
        "manager.grant" => "task.grant",
        "manager.stop" => "task.stop",
        name => name,
    };
    CAPABILITIES.iter().find(|c| c.name == name)
}

/// Whether `name`, as written in config or a grant, is `capability`, by
/// its name or an old one.
pub(crate) fn is(name: &str, capability: &str) -> bool {
    self::capability(name.trim()).is_some_and(|c| c.name == capability)
}

/// A capability on the command line (`--allow`, `manager grant`): one plete
/// knows, so a typo fails before anything is made.
pub fn parse_capability(s: &str) -> Result<String, String> {
    match capability(s.trim()) {
        Some(c) => Ok(c.name.to_string()),
        None => Err(format!(
            "{s:?} is not a capability; plete knows {}",
            CAPABILITIES
                .iter()
                .map(|c| c.name)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Whether this plete says it runs for the assistant: a hint, which
/// [`identity`] checks.
///
/// [`identity`]: crate::identity
pub fn assistant_mode() -> bool {
    crate::env::var(ASSISTANT_ENV).is_ok_and(|v| {
        let v = v.trim();
        !v.is_empty() && v != "0"
    })
}

/// Who runs this plete, as far as what it may do goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// A person, or an agent of a top-level task: not gated.
    User,
    /// The assistant, the root of the tree: gated by `[assistant] allow`.
    Root,
    /// The agent of a task with a parent: gated by [`effective`], and only
    /// over itself.
    Node(TaskRecord),
    /// A review's agent: gated like whoever asked for it, or the same for
    /// every review under `[review] read_only` ([`review_gate`]).
    Review(Box<ReviewRecord>),
}

/// Who the task this plete runs under makes the caller: the assistant is
/// the Root, a task with a parent a Node, and anything else, or no task,
/// the user.
fn classify(task: Option<&TaskRecord>) -> Caller {
    match task {
        Some(task) if task.kind == TaskKind::Assistant => Caller::Root,
        Some(task) if task.parent_id.is_some() => Caller::Node(task.clone()),
        _ => Caller::User,
    }
}

/// [`classify`] for the identity [`identity::identify`] found: a review's
/// agent is a [`Caller::Review`], whoever asked for the review.
fn classify_identity(me: &identity::Identity) -> Caller {
    match &me.review {
        Some(review) => Caller::Review(Box::new(review.clone())),
        None => classify(me.task.as_ref()),
    }
}

/// Who runs this plete, by the task it runs under ([`identity::identify`]),
/// never the working directory. A claim plete cannot confirm, or a database
/// error, is an error, so what is gated fails closed.
pub fn caller(app: &App) -> Result<Caller> {
    Ok(classify_identity(&identity::identify(app)?))
}

/// Whether this plete runs at the user's own terminal, the bar for acting as
/// the user where a top-level task's agent, also [`Caller::User`], must
/// not: it runs under no task, says it runs for none, and runs in no pane
/// of plete's tmux sessions, so an agent's window with its environment
/// cleared does not pass. An identity error is an error, so it fails
/// closed.
pub fn at_terminal(app: &App) -> Result<bool> {
    let me = identity::identify(app)?;
    let env_task = crate::env::var(crate::tasks::TASK_ID_ENV).ok();
    Ok(me.review.is_none()
        && at_terminal_of(
            me.task.as_ref(),
            env_task.as_deref(),
            assistant_mode(),
            || identity::runs_under_any(&crate::tmux::plete_pane_pids()),
        ))
}

/// [`at_terminal`], given the task this plete runs under, `$PLETE_TASK_ID`,
/// whether it says it runs for the assistant, and whether it runs in a pane
/// of plete's, which tmux is asked only when nothing else says no.
fn at_terminal_of(
    task: Option<&TaskRecord>,
    env_task: Option<&str>,
    assistant: bool,
    under_plete_pane: impl FnOnce() -> bool,
) -> bool {
    task.is_none()
        && env_task.is_none_or(|v| v.trim().is_empty())
        && !assistant
        && !under_plete_pane()
}

/// The capabilities `[assistant] allow` lists that plete knows: the root's
/// list, which every list below it is cut by.
fn root_list(app: &App) -> Vec<&'static str> {
    known(
        app.config
            .assistant
            .effective_allow()
            .iter()
            .map(String::as_str),
    )
}

/// The capabilities among `names` that plete knows, once each.
fn known<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'static str> {
    let mut list: Vec<&'static str> = Vec::new();
    for c in names.filter_map(|n| capability(n.trim())) {
        if !list.contains(&c.name) {
            list.push(c.name);
        }
    }
    list
}

/// What `node` holds itself, before its ancestors cut it: the root's list
/// for the assistant, and its grant for any other task, which passes it on
/// to the tasks under it.
fn own_list(app: &App, node: &TaskRecord) -> Result<Vec<&'static str>> {
    Ok(match node.kind {
        TaskKind::Assistant => root_list(app),
        TaskKind::Work => known(app.db.grants(&node.id)?.iter().map(String::as_str)),
        TaskKind::Setup => Vec::new(),
    })
}

/// What `node` may do: its grant, cut by each ancestor's own list up to
/// the assistant's `[assistant] allow`, so a child never holds what a
/// parent lacks. Read afresh at every check. Nothing for a task outside
/// the tree; a broken chain of parents is an error, so what is gated fails
/// closed.
pub fn effective(app: &App, node: &TaskRecord) -> Result<Vec<&'static str>> {
    if node.kind == TaskKind::Assistant {
        return Ok(root_list(app));
    }
    let ancestors = app.db.ancestors(&node.id)?;
    if ancestors
        .last()
        .is_none_or(|top| top.kind != TaskKind::Assistant)
    {
        return Ok(Vec::new());
    }
    let mut list = known(app.db.grants(&node.id)?.iter().map(String::as_str));
    for ancestor in &ancestors {
        let theirs = own_list(app, ancestor)?;
        list.retain(|c| theirs.contains(c));
    }
    Ok(list)
}

/// Who cut `capability` from `node`'s list when its grant names it: the
/// nearest ancestor whose own list lacks it, as "task <slug>" or
/// "`[assistant] allow` (<config path>)". Nothing when `node` holds it, or
/// its grant does not name it.
pub fn cut_by(app: &App, node: &TaskRecord, capability: &str) -> Result<Option<String>> {
    if effective(app, node)?.contains(&capability)
        || !app.db.grants(&node.id)?.iter().any(|g| is(g, capability))
    {
        return Ok(None);
    }
    for ancestor in app.db.ancestors(&node.id)? {
        if own_list(app, &ancestor)?.contains(&capability) {
            continue;
        }
        return Ok(Some(match ancestor.kind {
            TaskKind::Assistant => format!(
                "`[assistant] allow` ({})",
                config::config_path(&app.home).display()
            ),
            _ => crate::manager::label(&ancestor),
        }));
    }
    // Every ancestor holds it, yet `node` does not: it is outside the tree.
    Ok(Some("having no place under the assistant".into()))
}

/// A new child's grant: what it may do, and which of that is held
/// ([`ManagerPolicy::held`]), to record once it is made ([`record_held`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub caps: Vec<&'static str>,
    pub held: Vec<&'static str>,
}

/// What a new child gets when nobody names its grant: `[managers]
/// worker_default`, or `manager_default` for a planner (`manager_grant`).
/// Not cut here: its ancestors cut it at every check ([`effective`]).
pub fn default_grant(manager_grant: bool, policy: &ManagerPolicy) -> Vec<&'static str> {
    match manager_grant {
        true => policy.manager_default.clone(),
        false => policy.worker_default.clone(),
    }
}

/// The grant `by` may give a new child under `parent`: what it asks for
/// (`requested`), else the default (`manager_grant`: a planner's). Each name it asks for
/// must be a capability `parent` holds, and, for a task with a parent
/// asking, one it holds itself. Changes nothing.
pub fn check_grant(
    app: &App,
    by: &Caller,
    parent: &TaskRecord,
    manager_grant: bool,
    requested: Option<&[String]>,
    policy: &ManagerPolicy,
) -> Result<Grant> {
    let Some(requested) = requested else {
        return Ok(Grant {
            caps: default_grant(manager_grant, policy),
            held: Vec::new(),
        });
    };
    let parents = effective(app, parent)?;
    let own = match by {
        Caller::Node(node) => Some((node, effective(app, node)?)),
        Caller::User | Caller::Root => None,
        Caller::Review(_) => bail!("a review's agent grants nothing"),
    };
    let mut caps: Vec<&'static str> = Vec::new();
    for name in requested {
        let Some(c) = capability(name.trim()) else {
            bail!("{name} is not a capability plete knows");
        };
        if !parents.contains(&c.name) {
            let whose = match parent.kind {
                TaskKind::Assistant => format!(
                    "the assistant does not hold it (`[assistant] allow` in {})",
                    config::config_path(&app.home).display()
                ),
                _ => format!(
                    "its parent, {}, does not hold it",
                    crate::manager::label(parent)
                ),
            };
            bail!("cannot grant `{}`: {whose}", c.name);
        }
        if let Some((node, held)) = &own {
            if !held.contains(&c.name) {
                bail!(
                    "cannot grant `{}`: {} does not hold it itself",
                    c.name,
                    crate::manager::label(node)
                );
            }
        }
        if !caps.contains(&c.name) {
            caps.push(c.name);
        }
    }
    let held = caps
        .iter()
        .copied()
        .filter(|c| policy.held.contains(c))
        .collect();
    Ok(Grant { caps, held })
}

/// Record that `by` granted `target` the held capabilities `held`: in the
/// granter's `actions.log` with a notification (whatever `[assistant]
/// notify` says), or, for the user, in the assistant's log marked
/// `by user`, without one.
pub fn record_held(app: &App, by: &Caller, target: &TaskRecord, held: &[&str]) -> Result<()> {
    record_held_with(app, by, target, held, &|e: Event| notify::event(app, e))
}

fn record_held_with(
    app: &App,
    by: &Caller,
    target: &TaskRecord,
    held: &[&str],
    announce: &dyn Fn(Event),
) -> Result<()> {
    let (log, from, tag) = match by {
        Caller::User => (actions_log(&app.home), None, " by user"),
        Caller::Root => (
            actions_log(&app.home),
            Some(("Assistant".to_string(), NotifyLevel::Assistant, None)),
            "",
        ),
        Caller::Node(node) => (
            actions_log_for(app, node),
            Some((
                format!("Manager {}", node.slug),
                NotifyLevel::Manager,
                Some(node.slug.clone()),
            )),
            "",
        ),
        Caller::Review(_) => bail!("a review's agent grants nothing"),
    };
    for capability in held {
        let action = format!("granted held `{capability}` to task {}{tag}", target.slug);
        append(&log, capability, &action, Outcome::Done, None)?;
        if let Some((title, level, task)) = &from {
            announce(Event {
                kind: "grant".into(),
                level: Some(*level),
                task: task.clone(),
                title: title.clone(),
                body: action,
                ..Event::default()
            });
        }
    }
    Ok(())
}

/// What running a command takes, for the assistant.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Reads, or is plete's own plumbing.
    Free,
    /// A screen or a shell for a person to use.
    Interactive,
    /// Needs `capability`. `action` says what was done, for the log, in the
    /// past tense; `None` for a read, which is not logged.
    Needs {
        capability: &'static str,
        action: Option<String>,
    },
}

fn needs(capability: &'static str, action: String) -> Gate {
    Gate::Needs {
        capability,
        action: Some(action),
    }
}

/// Classify `command` (`None`: bare `plete`). `terminal` says whether one is
/// attached, which decides what `plete projects` does.
pub fn gate(command: Option<&Commands>, terminal: bool) -> Gate {
    let Some(command) = command else {
        return Gate::Interactive;
    };
    match command {
        Commands::Completions { .. }
        | Commands::Complete { .. }
        | Commands::InitShell
        | Commands::Ls { .. }
        | Commands::Path { .. }
        | Commands::Prs { .. }
        | Commands::Notify { command: None, .. }
        // Acts on the user's screen, so it asks `at_terminal` itself.
        | Commands::Open { .. }
        // Only ever to the caller's own parent; the command checks who that is.
        | Commands::Report { .. }
        // Its own todo list.
        | Commands::Todo { .. }
        // What was kept for it; the command refuses any other agent.
        | Commands::Brief { .. }
        // Reads only, and cuts itself to what the caller reaches.
        | Commands::Show { .. }
        // Reads only, and cuts itself to what the caller may see.
        | Commands::Search { .. }
        // Reads only.
        | Commands::Doctor { .. }
        // `ls` and `show` read; `refresh` and `clear` spend or delete, and a
        // task with a parent is refused them ([`node_only`]), which needs no
        // capability of the assistant's.
        | Commands::Warmup { .. }
        // Started by plete itself, under the command that was checked.
        | Commands::ReviewJob { .. }
        // Run by a person or the assistant; it applies nothing, and a node is
        // refused it elsewhere.
        | Commands::Budget { .. }
        | Commands::StoreSync
        | Commands::TaskHook { .. }
        | Commands::TaskStartup { .. }
        | Commands::Inbox { .. } => Gate::Free,
        Commands::Tasks | Commands::Explore | Commands::Exec { .. } | Commands::Chat { .. } => {
            Gate::Interactive
        }
        // Reads only.
        Commands::Agents {
            command: None | Some(AgentsCommands::Ls { .. } | AgentsCommands::Show { .. }),
        } => Gate::Free,
        // A profile is trusted instructions and a grant: the user's to write.
        Commands::Agents { .. } => Gate::Interactive,
        // The sender reads tokens no agent may, and installing it changes
        // what runs on the user's machine: the user's, at a terminal.
        Commands::Notify {
            command: Some(_), ..
        } => Gate::Interactive,
        Commands::InstallShell => needs("shell.install", "installed shell integration".into()),
        // Reads only.
        Commands::Alias {
            command: AliasCommands::Status,
        } => Gate::Free,
        // Both change what is on the user's machine, outside plete's home:
        // the user's, at a terminal.
        Commands::Alias { .. } | Commands::MigrateHome { .. } => Gate::Interactive,
        // Lists what is staged. Applying is the user's at a terminal (the
        // command refuses any agent's session too); discarding drops what
        // the user has not seen yet.
        Commands::Setup { command, .. } => match command {
            Some(SetupCommands::Status) => Gate::Free,
            // The chat, in a tmux session for a person to attach to.
            None | Some(SetupCommands::Apply | SetupCommands::Discard) => Gate::Interactive,
        },
        // A poll hands events on as the user's rules say; installing one
        // changes what runs on the user's machine.
        Commands::Watch { command, .. } => match command {
            None | Some(WatchCommands::Status) => Gate::Free,
            Some(WatchCommands::Install) => {
                needs("watch.install", "installed the GitHub watcher".into())
            }
            Some(WatchCommands::Uninstall) => {
                needs("watch.install", "removed the GitHub watcher".into())
            }
        },
        Commands::Clone { url } => needs("repo.clone", format!("cloned {url}")),
        Commands::Import { paths, .. } => needs(
            "repo.import",
            match paths.is_empty() {
                true => "imported from the scan roots".into(),
                false => format!("imported from {}", paths.join(", ")),
            },
        ),
        Commands::Sync { repo } => needs(
            "repo.sync",
            match repo {
                Some(repo) => format!("fetched {repo}"),
                None => "fetched the store".into(),
            },
        ),
        Commands::Review {
            command: Some(command),
            ..
        } => match command {
            // As `plete task open <review>`.
            ReviewCommands::Open { review, .. } => {
                needs("task.open", format!("opened review {review}"))
            }
            // Screens for the user, as `plete explore` is.
            ReviewCommands::Diff { .. } | ReviewCommands::Explore { .. } => Gate::Interactive,
        },
        Commands::Review { pr, repo, .. } => needs(
            "review.start",
            format!(
                "checked out {} for review",
                pr_label(pr.as_deref().unwrap_or_default(), repo.as_deref())
            ),
        ),
        Commands::Pr { command } => match command {
            PrCommands::Merge { pr, repo, .. } => {
                needs("pr.merge", format!("merged {}", pr_label(pr, repo.as_deref())))
            }
        },
        Commands::Task { command } => task_gate(command),
        Commands::Manager { command } => match command {
            ManagerCommands::New { name, .. } => needs(
                "task.create",
                format!("created task {name}, a planner, and started its agent"),
            ),
            // Each checks who asks and shows only what it may see.
            ManagerCommands::Ls { .. } => Gate::Free,
            // Starts only what is queued already, each through the same
            // start gate; the `Ended` hook runs it with no caller to check.
            ManagerCommands::Drain { .. } => Gate::Free,
            ManagerCommands::Subtree(command) => tree_gate(command),
        },
        Commands::Projects { command } => match command {
            None if terminal => Gate::Interactive,
            None | Some(ProjectCommands::Ls) => Gate::Needs {
                capability: "project.read",
                action: None,
            },
            Some(ProjectCommands::New { name, .. }) => {
                needs("project.create", format!("made project {name}"))
            }
            // Opens an editor, for a person.
            Some(ProjectCommands::Edit { .. }) => Gate::Interactive,
            Some(ProjectCommands::Rm { name, .. }) => {
                needs("project.delete", format!("deleted project {name}"))
            }
        },
        Commands::Worktree(WorktreeArgs { command, task }) => {
            let of = task
                .as_ref()
                .map(|t| format!(" of task {t}"))
                .unwrap_or_default();
            match command {
                WorktreeCommands::Ls | WorktreeCommands::Path { .. } => Gate::Free,
                WorktreeCommands::Add { repo, branch, .. } => {
                    let on = branch
                        .as_ref()
                        .map(|b| format!(" on {b}"))
                        .unwrap_or_default();
                    needs("worktree.add", format!("added a worktree of {repo}{on}{of}"))
                }
                WorktreeCommands::Rm { name, .. } => {
                    needs("worktree.rm", format!("removed worktree {name}{of}"))
                }
            }
        }
    }
}

fn task_gate(command: &TaskCommands) -> Gate {
    match command {
        TaskCommands::Ls { .. }
        | TaskCommands::Path { .. }
        | TaskCommands::Prs { .. }
        | TaskCommands::Last { .. } => Gate::Free,
        TaskCommands::New {
            name,
            project,
            repos,
            prompt,
            ..
        } => {
            let mut from: Vec<String> = repos.clone();
            if let Some(project) = project {
                from.insert(0, format!("project {project}"));
            }
            let mut action = format!("created task {name}");
            if !from.is_empty() {
                action.push_str(&format!(" ({})", from.join(", ")));
            }
            if prompt.is_some() {
                action.push_str(" and started its agent");
            }
            needs("task.create", action)
        }
        // Showing it is a read; setting it changes how much the task spends.
        TaskCommands::Wake { interval: None, .. } => Gate::Free,
        TaskCommands::Wake {
            name,
            interval: Some(interval),
        } => needs("task.grant", format!("set task {name} to wake: {interval}")),
        TaskCommands::Open { name, .. } => needs("task.open", format!("opened task {name}")),
        // Checks `assistant.interrupt` itself, and lands in the inbox
        // without it.
        TaskCommands::Send {
            name,
            interrupt: true,
            ..
        } if name.trim() == crate::assistant::SLUG => Gate::Free,
        TaskCommands::Send { name, message, .. } => needs(
            "task.send",
            format!("messaged task {name}: {}", first_line(message, 80)),
        ),
        TaskCommands::Interrupt { name } => needs("task.send", format!("interrupted task {name}")),
        TaskCommands::Restart { name, .. } => needs("task.open", format!("restarted task {name}")),
        // The user's word, at a terminal: never an agent's.
        TaskCommands::Adopt { .. } => Gate::Interactive,
        // As `task new --quiet` sets it.
        TaskCommands::Quiet { name, off } => needs(
            "task.create",
            match off {
                true => format!("let task {name} notify you again"),
                false => format!("made task {name} quiet"),
            },
        ),
        TaskCommands::Notify { name, state } => needs(
            "task.create",
            format!("set task {name} to notify you {state}"),
        ),
        TaskCommands::Archive {
            name, recursive, ..
        } => needs(
            "task.archive",
            format!("archived task {name}{}", with_under(*recursive)),
        ),
        TaskCommands::Unarchive { name, recursive } => needs(
            "task.unarchive",
            format!("unarchived task {name}{}", with_under(*recursive)),
        ),
        TaskCommands::Delete {
            name,
            recursive,
            reparent,
            ..
        } => needs(
            "task.delete",
            match reparent {
                true => format!("deleted task {name}, moving the tasks under it to its parent"),
                false => format!("deleted task {name}{}", with_under(*recursive)),
            },
        ),
        TaskCommands::Resync { name, .. } => needs(
            "task.resync",
            format!("copied project files into task {name} again"),
        ),
        TaskCommands::Parent { name, parent } => {
            needs("task.grant", format!("moved task {name} under {parent}"))
        }
        TaskCommands::Project { name, project, .. } => needs(
            "task.resync",
            format!("moved task {name} to project {project}"),
        ),
        // Each checks who asks and shows only what it may see.
        TaskCommands::Tree { .. } => Gate::Free,
        TaskCommands::Subtree(command) => tree_gate(command),
    }
}

/// The gate of a tree verb, under `plete task` or `plete manager`.
fn tree_gate(command: &TreeCommands) -> Gate {
    match command {
        // Checks who asks and shows only what it may see.
        TreeCommands::Show { .. } => Gate::Free,
        TreeCommands::Grant { name, caps, .. } => needs(
            "task.grant",
            match caps.is_empty() {
                true => format!("set task {name}'s grant to nothing"),
                false => format!("set task {name}'s grant to {}", caps.join(", ")),
            },
        ),
        TreeCommands::Budget { name, change, mode } => {
            let mut what = Vec::new();
            if let Some(change) = change {
                what.push(format!(
                    "by {}",
                    crate::manager::budget::change_label(*change)
                ));
            }
            if let Some(mode) = mode {
                what.push(format!("to mode {mode}"));
            }
            let mut action = format!("changed task {name}'s budget");
            if !what.is_empty() {
                action.push(' ');
                action.push_str(&what.join(" and "));
            }
            needs("task.grant", action)
        }
        TreeCommands::Pause { name } => needs("task.stop", format!("paused task {name}")),
        TreeCommands::Resume { name } => needs("task.stop", format!("resumed task {name}")),
        TreeCommands::Stop { name, .. } => needs(
            "task.stop",
            match name {
                Some(name) => format!("stopped task {name}"),
                None => "stopped every task under the assistant".into(),
            },
        ),
    }
}

/// `#42 of acme/api`: a PR as the user typed it, for the log.
fn pr_label(pr: &str, repo: Option<&str>) -> String {
    let pr = match pr.trim_start_matches('#').parse::<u64>() {
        Ok(number) => format!("#{number}"),
        Err(_) => pr.to_string(),
    };
    let repo = repo.map(|r| format!(" of {r}")).unwrap_or_default();
    format!("{pr}{repo}")
}

/// What a logged teardown adds when it took the tasks under it too.
fn with_under(recursive: bool) -> &'static str {
    match recursive {
        true => " and every task under it",
        false => "",
    }
}

/// The first non-blank line of `text`, cut to `max` characters.
fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or_default();
    if line.chars().count() <= max {
        return line.to_string();
    }
    let cut: String = line.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Why `allow` does not let the assistant use `capability`, or nothing when
/// it does.
pub fn refusal(capability: &str, allow: &[String], config_path: &Path) -> Option<String> {
    if allow.iter().any(|a| is(a, capability)) {
        return None;
    }
    let about = self::capability(capability).map_or("do that", |c| c.about);
    let mut message = format!(
        "the assistant may not {about}: `{capability}` is not in `[assistant] allow` in {}; \
         ask the user to do it, or to allow it there",
        config_path.display()
    );
    if config::ASSISTANT_DEFAULT_ON.contains(&capability) {
        message.push_str(&format!(
            " (`{capability}` is on unless `[assistant] deny` lists it; remove it there)"
        ));
    }
    let unknown: Vec<&str> = allow
        .iter()
        .map(|a| a.trim())
        .filter(|a| self::capability(a).is_none())
        .collect();
    if !unknown.is_empty() {
        message.push_str(&format!(
            " (it also lists {}, which plete does not know)",
            unknown.join(", ")
        ));
    }
    Some(message)
}

/// Whether `caller` holds `issue.create`, for a step that is skipped with a
/// note rather than refused (the user always does).
pub fn may_create_issues(app: &App, caller: &Caller) -> bool {
    match caller {
        Caller::User => true,
        Caller::Root => root_list(app).contains(&"issue.create"),
        Caller::Node(node) => effective(app, node).is_ok_and(|held| held.contains(&"issue.create")),
        Caller::Review(_) => false,
    }
}

/// Check that `caller` may create issues on GitHub (`issue.create`; the user
/// always may), `action` saying what: the refusal as an error, logged for the
/// assistant. Returns the action to [`Authorized::record`] once it has run.
pub fn authorize_issue_create(
    app: &App,
    caller: &Caller,
    action: String,
) -> Result<Option<Authorized>> {
    const CAP: &str = "issue.create";
    match caller {
        Caller::User => Ok(None),
        Caller::Root => {
            let log = actions_log(&app.home);
            if let Some(message) = refusal(
                CAP,
                &app.config.assistant.effective_allow(),
                &config::config_path(&app.home),
            ) {
                if let Err(e) = append(&log, CAP, &action, Outcome::Denied, None) {
                    eprintln!("plete: warning: could not write {}: {e:#}", log.display());
                }
                bail!(message);
            }
            Ok(Some(Authorized {
                capability: CAP,
                action,
                log,
                notify: app.config.assistant.notify().then(|| app.home.clone()),
            }))
        }
        Caller::Node(node) => {
            if !effective(app, node)?.contains(&CAP) {
                let about = self::capability(CAP).map_or("do that", |c| c.about);
                let cut = cut_by(app, node, CAP)?;
                bail!(node_refusal(&node.slug, about, CAP, cut.as_deref()));
            }
            Ok(Some(Authorized {
                capability: CAP,
                action,
                log: actions_log_for(app, node),
                notify: None,
            }))
        }
        Caller::Review(review) => bail!("review {}'s agent may not create issues", review.label()),
    }
}

/// Check that the caller may clone `url` into the store, which `plete
/// worktree add` and `plete task new --repo` do for a repository the store
/// lacks: the same `repo.clone` that `plete clone` needs, so no command
/// reaches the store without it. Returns the clone to [`Authorized::record`]
/// once it has run, logged (and for the assistant, announced) as `plete
/// clone` would be.
pub fn may_clone(app: &App, url: &str) -> Result<Option<Authorized>> {
    let action = format!("cloned {url}");
    let (message, authorized) = match caller(app)? {
        Caller::User => (None, None),
        Caller::Root => {
            let log = actions_log(&app.home);
            let message = refusal(
                "repo.clone",
                &app.config.assistant.effective_allow(),
                &config::config_path(&app.home),
            );
            // Logged as a refused `plete clone` is ([`authorize_as`]).
            if message.is_some() {
                if let Err(e) = append(&log, "repo.clone", &action, Outcome::Denied, None) {
                    eprintln!("plete: warning: could not write {}: {e:#}", log.display());
                }
            }
            let authorized = Authorized {
                capability: "repo.clone",
                action,
                log,
                notify: app.config.assistant.notify().then(|| app.home.clone()),
            };
            (message, Some(authorized))
        }
        Caller::Review(review) => (
            Some(format!(
                "review {}'s agent may not clone repositories",
                review.label()
            )),
            None,
        ),
        Caller::Node(node) => match effective(app, &node)?.contains(&"repo.clone") {
            true => {
                let authorized = Authorized {
                    capability: "repo.clone",
                    action,
                    log: actions_log_for(app, &node),
                    notify: None,
                };
                (None, Some(authorized))
            }
            false => {
                let about = self::capability("repo.clone").map_or("do that", |c| c.about);
                let cut = cut_by(app, &node, "repo.clone")?;
                let message = node_refusal(&node.slug, about, "repo.clone", cut.as_deref());
                (Some(message), None)
            }
        },
    };
    match message {
        None => Ok(authorized),
        Some(message) => bail!("{} is not in the store: {message}", url.escape_debug()),
    }
}

/// Whether `caller` may interrupt the assistant with what it sends
/// (`--interrupt`), `action` saying what: the refusal if not. Either way
/// it is logged, to the sender's `actions.log` (a person's and a top-level
/// task's, which are not gated, to the assistant's).
pub fn may_interrupt(app: &App, caller: &Caller, action: &str) -> Result<Option<String>> {
    const CAP: &str = "assistant.interrupt";
    let (log, refusal) = match caller {
        Caller::User => (actions_log(&app.home), None),
        Caller::Root => (
            actions_log(&app.home),
            Some("the assistant does not interrupt itself".to_string()),
        ),
        Caller::Review(review) => (
            actions_log(&app.home),
            Some(format!(
                "review {}'s agent may not interrupt the assistant",
                review.label()
            )),
        ),
        Caller::Node(node) => {
            let refusal = match effective(app, node)?.contains(&CAP) {
                true => None,
                false => {
                    let about = self::capability(CAP).map_or("do that", |c| c.about);
                    let cut = cut_by(app, node, CAP)?;
                    Some(node_refusal(&node.slug, about, CAP, cut.as_deref()))
                }
            };
            (actions_log_for(app, node), refusal)
        }
    };
    let outcome = match refusal {
        None => Outcome::Done,
        Some(_) => Outcome::Denied,
    };
    if let Err(e) = append(&log, CAP, action, outcome, None) {
        eprintln!("plete: warning: could not write {}: {e:#}", log.display());
    }
    Ok(refusal)
}

/// The command prefixes the assistant's harness pre-approves: the read-only
/// plete commands, its own, and the commands, plete's and others, of each
/// allowed capability.
pub fn allowed_commands(allow: &[String]) -> Vec<String> {
    let allowed = CAPABILITIES
        .iter()
        .filter(|c| allow.iter().any(|a| is(a, c.name)))
        .flat_map(|c| c.commands.iter().chain(c.external));
    READ_ONLY
        .iter()
        .chain(OWN)
        .chain(allowed)
        .map(|command| command.to_string())
        .collect()
}

/// The branches no gated agent may push to: `main`, `master` and the
/// default branch of each indexed repository, sorted, at most
/// [`MAX_DEFAULT_BRANCHES`] of them. Read at launch, so a repository cloned
/// later is covered from the next launch.
pub fn default_branches(app: &App) -> Result<Vec<String>> {
    let indexed = app
        .db
        .list_repos(None)?
        .into_iter()
        .map(|r| r.default_branch);
    Ok(most_used_branches(indexed))
}

/// `main`, `master` and the most common of `indexed`, up to
/// [`MAX_DEFAULT_BRANCHES`] (ties by name), sorted.
fn most_used_branches(indexed: impl Iterator<Item = String>) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for branch in indexed.filter(|b| !b.trim().is_empty()) {
        match counts.iter_mut().find(|(b, _)| *b == branch) {
            Some((_, n)) => *n += 1,
            None => counts.push((branch, 1)),
        }
    }
    counts.sort_by(|(a, m), (b, n)| n.cmp(m).then(a.cmp(b)));
    let mut branches: Vec<String> = FALLBACK_BRANCHES.map(str::to_string).to_vec();
    for (branch, _) in counts {
        if branches.len() == MAX_DEFAULT_BRANCHES {
            break;
        }
        if !branches.contains(&branch) {
            branches.push(branch);
        }
    }
    branches.sort();
    branches
}

/// What `[permissions] guards` denies every agent plete launches:
/// [`ALWAYS_DENY`], and pushing to any of `branches`. With `force_push`
/// (`[permissions] force_push`) only the force-push patterns of
/// [`FORCE_DENY`] are left out: pushes to `branches`, merges, mirrors and
/// repository settings stay denied.
pub fn denied_commands(branches: &[String], force_push: bool) -> Vec<String> {
    let mut deny: Vec<String> = ALWAYS_DENY
        .iter()
        .filter(|d| !(force_push && FORCE_DENY.contains(d)))
        .map(|d| d.to_string())
        .collect();
    for branch in branches {
        // With force pushes allowed, `+main` is still a push to main.
        if force_push {
            let plus = format!("git push * +{branch}");
            if !deny.contains(&plus) {
                deny.push(plus);
            }
        }
        for pattern in [
            format!("git push * {branch}"),
            format!("git push * *:{branch}"),
            // `refs/heads/b`, and `heads/b`, which git also resolves to
            // it, as the refspec or its destination.
            format!("git push * *heads/{branch}"),
        ] {
            if !deny.contains(&pattern) {
                deny.push(pattern);
            }
        }
    }
    deny
}

/// The commands outside plete of every capability not in `held`.
fn withheld_externals<'a>(held: &'a [&str]) -> impl Iterator<Item = &'static str> + 'a {
    CAPABILITIES
        .iter()
        .filter(move |c| !held.contains(&c.name))
        .flat_map(|c| c.external.iter().copied())
}

/// What `task`'s agent is denied: with `[permissions] guards`,
/// [`denied_commands`]. A task with a parent is also denied the commands outside plete of every capability it
/// does not hold, guards or not: the harness's half of [`effective`].
pub fn task_deny(app: &App, task: &TaskRecord) -> Result<Vec<String>> {
    let guards = app.config.permissions.guards();
    let mut deny = if guards {
        denied_commands(&default_branches(app)?, app.config.permissions.force_push())
    } else {
        Vec::new()
    };
    if task.parent_id.is_some() {
        add_withheld(&mut deny, &effective(app, task)?);
    }
    Ok(deny)
}

/// What `review`'s agent is denied. Under `[review] read_only`: what a
/// worker is denied that holds nothing (force-pushes, merges, pushes to a
/// default branch, `gh pr comment` and `gh pr review`), no push of any
/// kind, and the API forms of commenting and reviewing. Otherwise the
/// commands outside plete of what its requester's chain does not hold
/// (`[assistant] allow` with no requester), and [`denied_commands`] under
/// `[permissions] guards`. A lint, as [`ALWAYS_DENY`] is.
pub fn review_deny(app: &App, review: &ReviewRecord) -> Result<Vec<String>> {
    if app.config.review.read_only() {
        let mut deny = node_deny(
            &[],
            &default_branches(app)?,
            app.config.permissions.force_push(),
        );
        for command in REVIEW_DENY {
            if !deny.iter().any(|d| d == command) {
                deny.push(command.to_string());
            }
        }
        return Ok(deny);
    }
    let mut deny = if app.config.permissions.guards() {
        denied_commands(&default_branches(app)?, app.config.permissions.force_push())
    } else {
        Vec::new()
    };
    let held = match requester_caller(app, review)? {
        Some(Caller::Node(task)) => effective(app, &task)?,
        Some(Caller::Root) => root_list(app),
        Some(Caller::User) => every_capability(),
        // Asked for by a task that is gone: nothing is held.
        Some(Caller::Review(_)) | None => Vec::new(),
    };
    add_withheld(&mut deny, &held);
    Ok(deny)
}

fn every_capability() -> Vec<&'static str> {
    CAPABILITIES.iter().map(|c| c.name).collect()
}

/// Who a non-read-only review's agent is gated as: the assistant when no
/// task asked, else the task that did. `None`: a task asked and is gone.
fn requester_caller(app: &App, review: &ReviewRecord) -> Result<Option<Caller>> {
    let Some(id) = &review.requested_by else {
        return Ok(Some(Caller::Root));
    };
    Ok(app.db.get_task(id)?.map(|task| classify(Some(&task))))
}

fn node_deny(held: &[&str], branches: &[String], force_push: bool) -> Vec<String> {
    let mut deny = denied_commands(branches, force_push);
    add_withheld(&mut deny, held);
    deny
}

/// Add the commands outside plete of every capability not in `held`.
fn add_withheld(deny: &mut Vec<String>, held: &[&str]) {
    for command in withheld_externals(held) {
        if !deny.iter().any(|d| d == command) {
            deny.push(command.to_string());
        }
    }
}

/// Why the command the assistant was allowed did nothing, when it ran
/// without error but did not do what its action says: set by the command
/// through [`skipped`], read by [`Authorized::finish`].
static SKIPPED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Note that the command running did nothing, and why, so the assistant's
/// log says so rather than that it was done. Outside the assistant nothing
/// reads it.
pub fn skipped(why: String) {
    if let Ok(mut skipped) = SKIPPED.lock() {
        *skipped = Some(why);
    }
}

/// An action the assistant was allowed, to record once it has run.
pub struct Authorized {
    capability: &'static str,
    action: String,
    log: PathBuf,
    /// The plete home to queue its announcement in, when it is announced.
    notify: Option<PathBuf>,
}

/// Check that the caller may run `command`, before it does anything
/// ([`authorize_as`]). Returns the action to [`Authorized::finish`] when it
/// is one the log keeps.
///
/// Who the caller is comes from [`identity::identify`], whatever the
/// environment says; a caller it refuses is refused here, and one that
/// claims to be another is logged.
pub fn authorize(command: Option<&Commands>) -> Result<Option<Authorized>> {
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // Only what is gated, scoped, or only the root may do, opens the
    // index: plumbing like hooks and `plete report` never does.
    if gate(command, terminal) == Gate::Free
        && node_only(command).is_none()
        && matches!(node_scope(command), Some(Scope::NoTarget | Scope::Listed))
    {
        return Ok(None);
    }
    let app = App::open().context("check what this caller may do")?;
    let me = identity::identify(&app)?;
    if let Some(Commands::ReviewJob { review }) = command {
        check_review_job(&app.db, review, std::process::id())?;
        // The runner `plete review` started, as the task it runs for.
        if me.self_job {
            return Ok(None);
        }
    }
    authorize_as(&app, &classify_identity(&me), command, terminal)
}

/// Check that `caller` may run `command`: the assistant only what
/// `[assistant] allow` lets it, the agent of a task with a parent only what
/// [`node`] does, and anyone else anything. The `plete manager` verbs act
/// only on a task under the assistant, for everyone.
pub fn authorize_as(
    app: &App,
    caller: &Caller,
    command: Option<&Commands>,
    terminal: bool,
) -> Result<Option<Authorized>> {
    let gate = gate(command, terminal);
    if let Caller::Node(task) = caller {
        return node(app, task, command, gate, terminal);
    }
    if let Caller::Review(review) = caller {
        if app.config.review.read_only() {
            return review_gate(review, command);
        }
        return review_as_requester(app, review, command, terminal);
    }
    if *caller == Caller::Root && stops_all(command) {
        bail!(
            "only the user stops every task under the assistant; `plete task stop <task>` \
             stops one"
        );
    }
    if let Some(Scope::Verb(verb, target)) = node_scope(command) {
        if verb.reach() == Reach::Tree {
            let target = resolve(app, caller, &target)
                .map_err(|e| anyhow!("`plete {}`: {e:#}", verb.name()))?;
            in_scope(app, caller, verb, &target)?;
        }
    }
    if *caller == Caller::User {
        return Ok(None);
    }
    let (capability, action) = match gate {
        Gate::Free => return Ok(None),
        Gate::Interactive if terminal => return Ok(None),
        Gate::Interactive => bail!(
            "that opens a screen or shell for a person at a terminal, which the assistant \
             cannot use; ask the user to run it"
        ),
        Gate::Needs { capability, action } => (capability, action),
    };
    let settings = &app.config.assistant;
    let log = actions_log(&app.home);
    let config_path = config::config_path(&app.home);
    if let Some(message) = refusal(capability, &settings.effective_allow(), &config_path) {
        let about = self::capability(capability).map_or("", |c| c.about);
        let tried = action.unwrap_or_else(|| about.to_string());
        if let Err(e) = append(&log, capability, &tried, Outcome::Denied, None) {
            eprintln!("plete: warning: could not write {}: {e:#}", log.display());
        }
        bail!(message);
    }
    Ok(action.map(|action| Authorized {
        capability,
        action,
        log,
        notify: settings.notify().then(|| app.home.clone()),
    }))
}

/// What a review's agent may run under `[review] read_only`, the same for
/// every review: the read-only
/// commands `plete ls`, `plete path` and `plete prs`, and `plete report` when a
/// task asked for the review (the report itself finds the task). Nothing
/// that changes anything, in plete or outside it ([`review_deny`] is the
/// harness's half of this).
fn review_gate(review: &ReviewRecord, command: Option<&Commands>) -> Result<Option<Authorized>> {
    match command {
        Some(Commands::Ls { .. } | Commands::Path { .. } | Commands::Prs { .. }) => Ok(None),
        Some(Commands::Report { .. }) if review.requested_by.is_some() => Ok(None),
        Some(Commands::Report { .. }) => bail!(
            "review {} was not asked for by a task, so there is no one to report to",
            review.label()
        ),
        _ => bail!(
            "review {} may not run that: a review's agent only reads, with `plete ls`,              `plete path` and `plete prs`{}",
            review.label(),
            match review.requested_by {
                Some(_) => ", and reports with `plete report`",
                None => "",
            }
        ),
    }
}

/// A review's agent, when `[review] read_only` is off: gated like the task
/// that asked for it, else like the assistant. What only the root may
/// ([`node_only`]) stays refused to it, and `plete report` needs a requester.
fn review_as_requester(
    app: &App,
    review: &ReviewRecord,
    command: Option<&Commands>,
    terminal: bool,
) -> Result<Option<Authorized>> {
    if let Some(about) = node_only(command) {
        bail!(
            "review {} may not {about}: a review's agent reports with `plete report`",
            review.label()
        );
    }
    if matches!(command, Some(Commands::Report { .. })) && review.requested_by.is_none() {
        bail!(
            "review {} was not asked for by a task, so there is no one to report to",
            review.label()
        );
    }
    let Some(caller) = requester_caller(app, review)? else {
        // Fails closed: what is gated has no one to be gated as.
        if gate(command, terminal) == Gate::Free
            && matches!(node_scope(command), Some(Scope::NoTarget | Scope::Listed))
        {
            return Ok(None);
        }
        bail!(
            "the task that asked for review {} is gone, so its agent may not run that",
            review.label()
        );
    };
    authorize_as(app, &caller, command, terminal)
}

/// What `command` does that only the root may, for "task … may not …":
/// the assistant's own lists and the user's `stop --all`.
fn node_only(command: Option<&Commands>) -> Option<&'static str> {
    match command? {
        Commands::Todo { .. } => Some("keep the assistant's todo list"),
        // They spend a headless session or delete what others share; its
        // parent decides. Not `build`, which is internal: `task new` launches
        // it, and who it is judged to be by process ancestry is not reliable
        // once `task new` returns (it is anchored to the task's agent while
        // that runs, and to no one after), so it must not depend on it.
        Commands::Warmup {
            command: Some(WarmupCommands::Refresh { .. } | WarmupCommands::Clear { .. }),
        } => Some("rebuild or delete a warm-up"),
        Commands::Brief { .. } => Some("read what was kept for the assistant"),
        // Only `plete review` starts one, and a Node may not review.
        Commands::ReviewJob { .. } => Some("run review jobs"),
        // Run by a person or the assistant to try the classifier, never by
        // plete itself, and never by a node.
        Commands::Budget { .. } => Some("run budget classifications"),
        _ if stops_all(command) => Some("stop every task under the assistant"),
        _ => None,
    }
}

/// Whether `command` is `plete task stop --all` (or `manager stop --all`),
/// the user's alone (M11).
fn stops_all(command: Option<&Commands>) -> bool {
    matches!(
        command,
        Some(
            Commands::Manager {
                command: ManagerCommands::Subtree(TreeCommands::Stop { name: None, .. })
            } | Commands::Task {
                command: TaskCommands::Subtree(TreeCommands::Stop { name: None, .. })
            }
        )
    )
}

/// How to ask instead, ending every refusal a Node gets.
const ASK: &str = "ask with `plete report blocked|question \"…\"`";

/// Check that `node`, a task with a parent, may run `command`: only on
/// tasks in its reach ([`node_scope`], reads included), and only what its
/// grant holds once its ancestors cut it ([`effective`]). An action it may
/// take is logged to its own `actions.log`, unannounced.
fn node(
    app: &App,
    node: &TaskRecord,
    command: Option<&Commands>,
    gate: Gate,
    terminal: bool,
) -> Result<Option<Authorized>> {
    let slug = &node.slug;
    if let Some(about) = node_only(command) {
        bail!(
            "task {slug} may not {about}: a task with a parent tells its parent with \
             `plete report progress|done|blocked|question \"…\"`"
        );
    }
    let caller = Caller::Node(node.clone());
    // `plete projects ls` is a read `plete.read` covers, though no rule says
    // what a task with a parent may run it on.
    if matches!(
        command,
        Some(Commands::Projects {
            command: None | Some(ProjectCommands::Ls)
        })
    ) && reads_all(app, &caller)?
    {
        return Ok(None);
    }
    match node_scope(command) {
        None => bail!(
            "task {slug} may not run that: plete has no rule for what a task with a parent \
             may run it on; {ASK}"
        ),
        Some(Scope::NoTarget | Scope::Listed) => {}
        Some(Scope::Verb(verb, target)) => {
            let found = match verb.is_read() {
                true => resolve_read(app, &caller, &target),
                false => resolve(app, &caller, &target),
            };
            let target = match found {
                Ok(target) => target,
                Err(e) => bail!(out_of_reach(slug, verb, &format!("{target} ({e:#})"))),
            };
            read_scope(app, &caller, verb, &target)?;
        }
    }
    let (capability, action) = match gate {
        Gate::Free => return Ok(None),
        Gate::Interactive if terminal => return Ok(None),
        Gate::Interactive => bail!(
            "that opens a screen or shell for a person at a terminal, which task {slug}'s \
             agent cannot use; {ASK}"
        ),
        Gate::Needs { capability, action } => (capability, action),
    };
    if !effective(app, node)?.contains(&capability) {
        let about = self::capability(capability).map_or("do that", |c| c.about);
        let cut = cut_by(app, node, capability)?;
        bail!(node_refusal(slug, about, capability, cut.as_deref()));
    }
    Ok(action.map(|action| Authorized {
        capability,
        action,
        log: actions_log_for(app, node),
        notify: None,
    }))
}

/// A task a command names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// By name, slug, id or (unless `exact`) the start of one slug.
    Key { key: String, exact: bool },
    /// The task a command run here is about ([`tasks::current`]), or the
    /// one named.
    ///
    /// [`tasks::current`]: crate::tasks::current
    Current(Option<String>),
    /// The parent of a new task: `assistant`, a task named exactly, or
    /// (`None`) the caller's default: the assistant for the assistant, and
    /// itself for a task with a parent.
    Parent(Option<String>),
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Key { key, .. } | Target::Current(Some(key)) | Target::Parent(Some(key)) => {
                write!(f, "{key:?}")
            }
            Target::Current(None) => write!(f, "the task it runs in"),
            Target::Parent(None) => write!(f, "its default parent"),
        }
    }
}

/// The task `target` names for `caller`: for a task with a parent, only
/// itself or a task below it, so no name or prefix reaches outside its
/// subtree; for anyone else, as the commands find tasks.
pub fn resolve(app: &App, caller: &Caller, target: &Target) -> Result<TaskRecord> {
    let Caller::Node(node) = caller else {
        return match target {
            Target::Key { key, exact: false } => crate::tasks::find(app, key),
            Target::Key { key, exact: true } => crate::tasks::find_exact(app, key),
            Target::Current(key) => crate::tasks::current(app, key.as_deref()),
            Target::Parent(Some(key)) if key.trim() == crate::assistant::SLUG => {
                crate::manager::root(app)
            }
            Target::Parent(Some(key)) => crate::tasks::find_exact(app, key),
            Target::Parent(None) => match caller {
                Caller::Root => crate::manager::root(app),
                _ => bail!("a task you make has no parent unless you give --parent"),
            },
        };
    };
    let (key, exact) = match target {
        // It runs in itself: [`identity::identify`] said so.
        Target::Current(None) | Target::Parent(None) => return Ok(node.clone()),
        Target::Key { key, exact } => (key, *exact),
        Target::Current(Some(key)) => (key, false),
        Target::Parent(Some(key)) => (key, true),
    };
    let mut reach = vec![node.clone()];
    reach.extend(app.db.descendants(&node.id)?.into_iter().map(|(t, _)| t));
    crate::tasks::find_in(&reach, key, !exact)
        .with_context(|| format!("among task {} and the tasks below it", node.slug))
}

/// [`resolve`], for the caller running this plete: how a command finds the
/// task it was checked against.
pub fn resolve_target(app: &App, target: &Target) -> Result<(Caller, TaskRecord)> {
    let caller = caller(app)?;
    let task = resolve(app, &caller, target)?;
    Ok((caller, task))
}

/// The task a command runs `verb` on, found and checked as [`authorize`]
/// found and checked it: by [`resolve_target`], then [`in_scope`].
pub fn scoped_target(app: &App, verb: Verb, target: Target) -> Result<TaskRecord> {
    let caller = caller(app)?;
    let task = target_of(app, &caller, verb, &target)?;
    Ok(task)
}

/// The task `target` names for `caller` to run `verb` on, found and checked:
/// a read verb ([`Verb::is_read`]) as a caller that [`reads_all`] may, any
/// other as [`resolve`] and [`in_scope`] have it. What `plete task last` and
/// `show` run.
pub fn target_of(app: &App, caller: &Caller, verb: Verb, target: &Target) -> Result<TaskRecord> {
    let task = match verb.is_read() {
        true => resolve_read(app, caller, target)?,
        false => resolve(app, caller, target)?,
    };
    read_scope(app, caller, verb, &task)?;
    Ok(task)
}

/// Whether `caller` reads beyond its own subtree: a task whose effective
/// grant holds `plete.read` (so one an ancestor cut does not). Never a
/// review. Only the read commands ask ([`Verb::is_read`], [`lists`],
/// `plete show`, `plete projects ls`); every other command keeps [`resolve`]
/// and [`in_scope`].
pub fn reads_all(app: &App, caller: &Caller) -> Result<bool> {
    match caller {
        Caller::Node(node) => Ok(effective(app, node)?.contains(&"plete.read")),
        _ => Ok(false),
    }
}

/// [`resolve`], for a read ([`Verb::is_read`]): a caller that [`reads_all`]
/// finds any task, as the user does; anyone else, as [`resolve`].
pub fn resolve_read(app: &App, caller: &Caller, target: &Target) -> Result<TaskRecord> {
    match target {
        // Itself, and a parent for a new task: no search to widen.
        Target::Current(None) | Target::Parent(_) => resolve(app, caller, target),
        Target::Key { .. } | Target::Current(Some(_)) if reads_all(app, caller)? => {
            resolve(app, &Caller::User, target)
        }
        _ => resolve(app, caller, target),
    }
}

/// [`in_scope`], for a read verb: a caller that [`reads_all`] is held only
/// to what holds for anyone (a `task show` of a task with a parent).
pub fn read_scope(app: &App, caller: &Caller, verb: Verb, target: &TaskRecord) -> Result<()> {
    match verb.is_read() && reads_all(app, caller)? {
        true => in_scope(app, &Caller::User, verb, target),
        false => in_scope(app, caller, verb, target),
    }
}

/// A command that names a task, by what a task with a parent may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    WorktreeAdd,
    WorktreeLs,
    WorktreePath,
    TaskLast,
    TaskPath,
    TaskPrs,
    TaskSend,
    TaskInterrupt,
    TaskOpen,
    TaskArchive,
    TaskUnarchive,
    TaskDelete,
    TaskResync,
    TaskProject,
    TaskParent,
    TaskWake,
    TaskNew,
    ManagerNew,
    ManagerShow,
    ManagerGrant,
    ManagerBudget,
    ManagerPause,
    ManagerResume,
    ManagerStop,
}

/// Which tasks a task with a parent may run a [`Verb`] on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Itself.
    Own,
    /// Itself, or a task below it.
    OwnOrBelow,
    /// A task below it.
    Below,
    /// The parent of a new task: itself or a task below it.
    Parent,
    /// A task below it; and for anyone, a task under the assistant.
    Tree,
}

impl Verb {
    /// The command, after `plete `.
    pub fn name(self) -> &'static str {
        match self {
            Verb::WorktreeAdd => "worktree add",
            Verb::WorktreeLs => "worktree ls",
            Verb::WorktreePath => "worktree path",
            Verb::TaskLast => "task last",
            Verb::TaskPath => "task path",
            Verb::TaskPrs => "task prs",
            Verb::TaskSend => "task send",
            Verb::TaskInterrupt => "task interrupt",
            Verb::TaskOpen => "task open",
            Verb::TaskArchive => "task archive",
            Verb::TaskUnarchive => "task unarchive",
            Verb::TaskDelete => "task delete",
            Verb::TaskResync => "task resync",
            Verb::TaskProject => "task project",
            Verb::TaskParent => "task parent",
            Verb::TaskWake => "task wake",
            Verb::TaskNew => "task new",
            Verb::ManagerNew => "manager new",
            Verb::ManagerShow => "task show",
            Verb::ManagerGrant => "task grant",
            Verb::ManagerBudget => "task budget",
            Verb::ManagerPause => "task pause",
            Verb::ManagerResume => "task resume",
            Verb::ManagerStop => "task stop",
        }
    }

    /// Whether the verb only reads, and so may reach every task for a
    /// caller that [`reads_all`]. A new verb is not one until it is here.
    pub fn is_read(self) -> bool {
        matches!(
            self,
            Verb::TaskLast | Verb::TaskPath | Verb::TaskPrs | Verb::ManagerShow
        )
    }

    pub fn reach(self) -> Reach {
        match self {
            Verb::WorktreeAdd | Verb::WorktreeLs | Verb::WorktreePath => Reach::Own,
            Verb::TaskLast | Verb::TaskPath | Verb::TaskPrs | Verb::TaskWake => Reach::OwnOrBelow,
            Verb::TaskSend
            | Verb::TaskInterrupt
            | Verb::TaskOpen
            | Verb::TaskArchive
            | Verb::TaskUnarchive
            | Verb::TaskDelete
            | Verb::TaskResync
            | Verb::TaskProject
            | Verb::TaskParent => Reach::Below,
            Verb::TaskNew | Verb::ManagerNew => Reach::Parent,
            Verb::ManagerShow
            | Verb::ManagerGrant
            | Verb::ManagerBudget
            | Verb::ManagerPause
            | Verb::ManagerResume
            | Verb::ManagerStop => Reach::Tree,
        }
    }
}

/// What a command may be run on by a task with a parent.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scope {
    /// It names no task: reads of the store, plumbing, screens.
    NoTarget,
    /// A list it cuts down to the caller and the tasks below it itself.
    Listed,
    /// The task `Target` names, which must be in the verb's reach.
    Verb(Verb, Target),
}

/// The scope of a tree verb, under `plete task` or `plete manager`.
fn tree_scope(command: &TreeCommands) -> Option<Scope> {
    let key = |key: &String| Target::Key {
        key: key.clone(),
        exact: false,
    };
    let verb = |verb: Verb, target: Target| Some(Scope::Verb(verb, target));
    match command {
        TreeCommands::Show { name, .. } => verb(Verb::ManagerShow, key(name)),
        TreeCommands::Grant { name, .. } => verb(Verb::ManagerGrant, key(name)),
        TreeCommands::Budget { name, .. } => verb(Verb::ManagerBudget, key(name)),
        TreeCommands::Pause { name } => verb(Verb::ManagerPause, key(name)),
        TreeCommands::Resume { name } => verb(Verb::ManagerResume, key(name)),
        TreeCommands::Stop {
            name: Some(name), ..
        } => verb(Verb::ManagerStop, key(name)),
        // `--all`: refused to all but the user before this is asked
        // ([`node_only`]).
        TreeCommands::Stop { name: None, .. } => Some(Scope::NoTarget),
    }
}

/// The table of what a task with a parent may run each command on
/// (`None`, bare `plete`: the tasks screen). A command it leaves out is
/// refused to every task with a parent, reads included, so a new one fails
/// closed until it says.
fn node_scope(command: Option<&Commands>) -> Option<Scope> {
    let Some(command) = command else {
        return Some(Scope::NoTarget);
    };
    let key = |key: &String| Target::Key {
        key: key.clone(),
        exact: false,
    };
    let verb = |verb: Verb, target: Target| Some(Scope::Verb(verb, target));
    match command {
        Commands::Completions { .. }
        | Commands::Complete { .. }
        | Commands::InitShell
        | Commands::Ls { .. }
        | Commands::Path { .. }
        | Commands::Prs { .. }
        | Commands::Notify { command: None, .. }
        | Commands::Agents {
            command: None | Some(AgentsCommands::Ls { .. } | AgentsCommands::Show { .. }),
        }
        | Commands::Report { .. }
        | Commands::Todo { .. }
        | Commands::Brief { .. }
        | Commands::ReviewJob { .. }
        | Commands::Budget { .. }
        | Commands::StoreSync
        | Commands::TaskHook { .. }
        | Commands::TaskStartup { .. }
        | Commands::Inbox { .. }
        // What a task with a parent may not do of it is `node_only`'s.
        | Commands::Warmup { .. }
        // Into the store, which no task owns: only with `repo.clone`.
        | Commands::Clone { .. }
        | Commands::Tasks
        | Commands::Explore
        | Commands::Exec { .. }
        | Commands::Chat { .. }
        // On a pull request, not a task: held, so only when granted by name.
        | Commands::Pr { .. } => Some(Scope::NoTarget),
        Commands::Watch {
            command: None | Some(WatchCommands::Status),
            ..
        } => Some(Scope::NoTarget),
        // Cuts itself to the reports and messages of the caller and the
        // tasks below it.
        Commands::Show { .. } => Some(Scope::Listed),
        // Cuts itself to the sources the caller may see.
        Commands::Search { .. } => Some(Scope::Listed),
        // Setup is the user's: a task with a parent only reads what is
        // staged.
        Commands::Setup { command, .. } => match command {
            Some(SetupCommands::Status) => Some(Scope::NoTarget),
            None | Some(SetupCommands::Apply | SetupCommands::Discard) => None,
        },
        Commands::Worktree(WorktreeArgs { command, task }) => {
            let current = Target::Current(task.clone());
            match command {
                WorktreeCommands::Add { .. } => verb(Verb::WorktreeAdd, current),
                WorktreeCommands::Ls => verb(Verb::WorktreeLs, current),
                WorktreeCommands::Path { .. } => verb(Verb::WorktreePath, current),
                WorktreeCommands::Rm { .. } => None,
            }
        }
        Commands::Task { command } => match command {
            TaskCommands::Ls { .. } => Some(Scope::Listed),
            TaskCommands::Last { name, .. } => verb(Verb::TaskLast, key(name)),
            TaskCommands::Path { name } => verb(Verb::TaskPath, key(name)),
            TaskCommands::Prs { name, .. } => verb(Verb::TaskPrs, Target::Current(name.clone())),
            // To the assistant only as an interrupt, which checks
            // `assistant.interrupt` itself.
            TaskCommands::Send {
                name,
                interrupt: true,
                ..
            } if name.trim() == crate::assistant::SLUG => Some(Scope::NoTarget),
            TaskCommands::Send { name, .. } => verb(Verb::TaskSend, key(name)),
            TaskCommands::Interrupt { name } => verb(Verb::TaskInterrupt, key(name)),
            TaskCommands::Open { name, .. } => verb(Verb::TaskOpen, key(name)),
            TaskCommands::Restart { name, .. } => verb(Verb::TaskOpen, key(name)),
            // Only the user vouches for an agent.
            TaskCommands::Adopt { .. } => None,
            // Only the user or the assistant quiets a task.
            TaskCommands::Quiet { .. } | TaskCommands::Notify { .. } => None,
            TaskCommands::Archive {
                name, recursive, ..
            } => verb(
                Verb::TaskArchive,
                Target::Key {
                    key: name.clone(),
                    exact: *recursive,
                },
            ),
            TaskCommands::Unarchive { name, .. } => verb(Verb::TaskUnarchive, key(name)),
            TaskCommands::Delete { name, .. } => verb(
                Verb::TaskDelete,
                Target::Key {
                    key: name.clone(),
                    exact: true,
                },
            ),
            TaskCommands::Resync { name, .. } => verb(Verb::TaskResync, key(name)),
            TaskCommands::Project { name, .. } => verb(Verb::TaskProject, key(name)),
            TaskCommands::Parent { name, .. } => verb(Verb::TaskParent, key(name)),
            TaskCommands::Wake { name, .. } => verb(Verb::TaskWake, key(name)),
            TaskCommands::Tree { .. } => Some(Scope::Listed),
            TaskCommands::Subtree(command) => tree_scope(command),
            TaskCommands::New { delegation, .. } => verb(
                Verb::TaskNew,
                Target::Parent(delegation.parent.clone()),
            ),
        },
        Commands::Manager { command } => match command {
            ManagerCommands::New { delegation, .. } => verb(
                Verb::ManagerNew,
                Target::Parent(delegation.parent.clone()),
            ),
            ManagerCommands::Ls { .. } => Some(Scope::Listed),
            ManagerCommands::Subtree(command) => tree_scope(command),
            // Starts only what is queued already.
            ManagerCommands::Drain { .. } => Some(Scope::NoTarget),
        },
        _ => None,
    }
}

/// Check that `caller` may run `verb` on `target`: a task with a parent
/// only on the tasks in the verb's [`Reach`], and anyone a `plete manager`
/// verb only on a task under the assistant.
pub fn in_scope(app: &App, caller: &Caller, verb: Verb, target: &TaskRecord) -> Result<()> {
    if verb.reach() == Reach::Tree
        && (target.parent_id.is_none() || target.kind == TaskKind::Assistant)
    {
        bail!(
            "`plete {}` is for a task under the assistant, and task {} has no parent",
            verb.name(),
            target.slug
        );
    }
    if let Caller::Review(review) = caller {
        bail!(
            "review {} may not run `plete {}`: a review's agent only reads",
            review.label(),
            verb.name()
        );
    }
    let Caller::Node(node) = caller else {
        return Ok(());
    };
    let own = target.id == node.id;
    let below = !own && app.db.is_strict_descendant(&target.id, &node.id)?;
    let reached = match verb.reach() {
        Reach::Own => own,
        Reach::OwnOrBelow => own || below,
        Reach::Below | Reach::Tree => below,
        Reach::Parent => own || below,
    };
    match reached {
        true => Ok(()),
        false => bail!(out_of_reach(
            &node.slug,
            verb,
            &format!("task {}", target.slug)
        )),
    }
}

/// Why task `slug` may not run `verb` on `what`.
fn out_of_reach(slug: &str, verb: Verb, what: &str) -> String {
    let reach = match verb.reach() {
        Reach::Own => "itself",
        Reach::OwnOrBelow => "itself and the tasks below it",
        Reach::Below | Reach::Tree => "the tasks below it",
        Reach::Parent => "itself and the tasks below it",
    };
    let sideways = match verb {
        Verb::TaskSend | Verb::TaskInterrupt => "; tasks never message each other otherwise",
        _ => "",
    };
    format!(
        "task {slug} may not run `plete {}` on {what}: it may run it only on {reach}{sideways}; \
         {ASK}",
        verb.name()
    )
}

/// Whether `caller` sees `task` in a list (`task ls`, `manager ls`): a task
/// with a parent only itself and the tasks below it.
pub fn lists(app: &App, caller: &Caller, task: &TaskRecord) -> Result<bool> {
    match caller {
        Caller::Review(_) => Ok(false),
        Caller::Node(node) => Ok(task.id == node.id
            || app.db.is_strict_descendant(&task.id, &node.id)?
            || reads_all(app, caller)?),
        Caller::User | Caller::Root => Ok(true),
    }
}

/// Why task `slug` may not do `about` (`capability`): its grant does not
/// name it (`cut` None), so its parent may grant it, or an ancestor's list
/// cut it, named by `cut`.
fn node_refusal(slug: &str, about: &str, capability: &str, cut: Option<&str>) -> String {
    match cut {
        None => format!(
            "task {slug} may not {about}: `{capability}` is not in its grant, which its \
             parent sets; {ASK}"
        ),
        Some(by) => format!(
            "task {slug} may not {about}: `{capability}` is in its grant but cut by {by}; \
             {ASK}"
        ),
    }
}

impl Authorized {
    /// Record how the action went, and announce it when it was done.
    pub fn finish(self, result: &Result<()>) {
        let skipped = SKIPPED.lock().ok().and_then(|mut s| s.take());
        let (outcome, error) = match (result, skipped) {
            (Ok(()), None) => (Outcome::Done, None),
            (Ok(()), Some(why)) => (Outcome::Skipped, Some(why)),
            (Err(e), _) => (Outcome::Failed, Some(format!("{e:#}"))),
        };
        self.write(outcome, error);
    }

    /// Record a step run inside another command, such as the store clone
    /// `worktree add <url>` makes: done, or failed with `error`. Unlike
    /// [`Authorized::finish`] it leaves a [`skipped`] note to the command.
    pub fn record(self, error: Option<String>) {
        let outcome = match error {
            None => Outcome::Done,
            Some(_) => Outcome::Failed,
        };
        self.write(outcome, error);
    }

    fn write(self, outcome: Outcome, error: Option<String>) {
        if let Err(e) = append(
            &self.log,
            self.capability,
            &self.action,
            outcome,
            error.as_deref(),
        ) {
            eprintln!(
                "plete: warning: could not write {}: {e:#}",
                self.log.display()
            );
        }
        if let (Outcome::Done, Some(home)) = (outcome, &self.notify) {
            notify::event_in(
                home,
                Event {
                    kind: "action".into(),
                    level: Some(NotifyLevel::Assistant),
                    title: "Assistant".into(),
                    body: self.action,
                    ..Event::default()
                },
            );
        }
    }
}

/// A review job runs the command its review's row records, so only a job
/// `plete review` recorded runs, once, and as the runner it launched
/// (`runner`, the pid `plete review` recorded, or none yet): not a command an
/// agent has named itself.
pub fn check_review_job(db: &crate::db::Database, review_id: &str, runner: u32) -> Result<()> {
    let Some(review) = db.get_review(review_id)? else {
        bail!("review jobs run only for a review plete knows; {review_id} is none");
    };
    let Some(job) = review.job else {
        bail!("review {} has no job to run", review.slug);
    };
    if job.exit_code.is_some() {
        bail!("review {}'s job has ended already", review.slug);
    }
    if job.pid.is_some_and(|pid| pid != runner) {
        bail!("review {}'s job is another runner's", review.slug);
    }
    Ok(())
}

/// Log something plete did to keep an agent's wake channel working, as its own
/// words in the assistant's log.
pub fn log_wake(home: &Path, action: &str, outcome: Outcome) -> Result<()> {
    append(&actions_log(home), "wake", action, outcome, None)
}

/// Log that `who`, the agent plete identified, claimed to be another
/// ([`identity::identify`]). Only plete's own words: what it claimed, and
/// what it ran, are the agent's, and the assistant reads this log as its
/// own record.
pub fn log_mismatch(home: &Path, who: &str) {
    let log = actions_log(home);
    let action = format!("{who} claimed to be another task or the assistant");
    if let Err(e) = append(&log, "identity", &action, Outcome::Denied, None) {
        eprintln!("plete: warning: could not write {}: {e:#}", log.display());
    }
}

pub fn actions_log(home: &Path) -> PathBuf {
    config::assistant_dir(home).join("actions.log")
}

/// Where `task`'s actions are logged: the assistant's [`actions_log`], or
/// `actions.log` in the task's directory.
pub fn actions_log_for(app: &App, task: &TaskRecord) -> PathBuf {
    crate::tasks::task_dir(app, task).join("actions.log")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Done,
    Failed,
    Denied,
    /// It ran without error but did nothing: `error` says why.
    Skipped,
}

/// One line of `actions.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRecord {
    pub at: i64,
    pub capability: String,
    pub action: String,
    pub outcome: Outcome,
    /// Why it failed, or why it did nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Append one record to the log, as a single line in a single write so two
/// pletes writing at once do not interleave.
pub fn append(
    log: &Path,
    capability: &str,
    action: &str,
    outcome: Outcome,
    error: Option<&str>,
) -> Result<()> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let record = ActionRecord {
        at: now_secs(),
        capability: capability.to_string(),
        action: action.to_string(),
        outcome,
        error: error.map(str::to_string),
    };
    let mut line = serde_json::to_string(&record)?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| format!("open {}", log.display()))?;
    file.write_all(line.as_bytes())
        .with_context(|| format!("write {}", log.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tasks::RunState;
    use crate::db::Database;
    use clap::Parser;

    fn gate_of(args: &[&str]) -> Gate {
        let cli =
            crate::cli::Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied()))
                .unwrap();
        gate(cli.command.as_ref(), false)
    }

    fn needs_of(args: &[&str]) -> (&'static str, Option<String>) {
        match gate_of(args) {
            Gate::Needs { capability, action } => (capability, action),
            other => panic!("{args:?}: {other:?}"),
        }
    }

    #[test]
    fn warmup_commands_need_no_capability_and_a_task_with_a_parent_may_only_read() {
        for args in [
            &["warmup"][..],
            &["warmup", "ls"],
            &["warmup", "show", "p", "s"],
            &["warmup", "refresh", "p"],
            &["warmup", "clear"],
            &["warmup", "build", "p", "s"],
        ] {
            assert_eq!(gate_of(args), Gate::Free, "{args:?}");
        }
        let only_root = |args: &[&str]| {
            let cli = crate::cli::Cli::try_parse_from(
                std::iter::once("plete").chain(args.iter().copied()),
            )
            .unwrap();
            node_only(cli.command.as_ref())
        };
        assert_eq!(only_root(&["warmup", "ls"]), None);
        assert_eq!(only_root(&["warmup", "show", "p", "s"]), None);
        // The build `task new` launches may run anchored to the task that made it.
        assert_eq!(only_root(&["warmup", "build", "p", "s"]), None);
        for args in [&["warmup", "refresh", "p"][..], &["warmup", "clear"]] {
            assert_eq!(only_root(args), Some("rebuild or delete a warm-up"));
        }
    }

    #[test]
    fn recursive_teardown_is_logged_as_taking_the_subtree() {
        for (verb, past) in [
            ("archive", "archived"),
            ("unarchive", "unarchived"),
            ("delete", "deleted"),
        ] {
            let (_, action) = needs_of(&["task", verb, "x"]);
            assert_eq!(action.unwrap(), format!("{past} task x"));
            let (_, action) = needs_of(&["task", verb, "x", "--recursive"]);
            assert_eq!(
                action.unwrap(),
                format!("{past} task x and every task under it")
            );
        }
        // `--reparent` takes `task.delete`, as a delete does.
        let (capability, action) = needs_of(&["task", "delete", "x", "--reparent"]);
        assert_eq!(capability, "task.delete");
        assert_eq!(
            action.unwrap(),
            "deleted task x, moving the tasks under it to its parent"
        );
    }

    #[test]
    fn mutating_commands_need_their_capability() {
        let cases: &[(&[&str], &str, &str)] = &[
            (
                &["task", "new", "fix-login", "--repo", "api"],
                "task.create",
                "created task fix-login (api)",
            ),
            (
                &["task", "new", "x", "--project", "web", "--prompt", "go"],
                "task.create",
                "created task x (project web) and started its agent",
            ),
            (
                &["task", "send", "fix-x", "also add tests\nand docs"],
                "task.send",
                "messaged task fix-x: also add tests",
            ),
            (
                &["task", "interrupt", "x"],
                "task.send",
                "interrupted task x",
            ),
            (&["task", "archive", "x"], "task.archive", "archived task x"),
            (
                &["task", "unarchive", "x"],
                "task.unarchive",
                "unarchived task x",
            ),
            (
                &["task", "delete", "x", "-f"],
                "task.delete",
                "deleted task x",
            ),
            (&["task", "open", "x"], "task.open", "opened task x"),
            (
                &["task", "restart", "x", "--force"],
                "task.open",
                "restarted task x",
            ),
            (
                &["worktree", "add", "api", "-b", "feat", "--task", "x"],
                "worktree.add",
                "added a worktree of api on feat of task x",
            ),
            (
                &["worktree", "rm", "api"],
                "worktree.rm",
                "removed worktree api",
            ),
            (
                &["review", "#42", "--repo", "acme/api"],
                "review.start",
                "checked out #42 of acme/api for review",
            ),
            (
                &["review", "open", "api-42"],
                "task.open",
                "opened review api-42",
            ),
            (
                &[
                    "pr", "merge", "42", "--repo", "acme/api", "--method", "squash",
                ],
                "pr.merge",
                "merged #42 of acme/api",
            ),
            (
                &["pr", "merge", "https://github.com/acme/api/pull/7"],
                "pr.merge",
                "merged https://github.com/acme/api/pull/7",
            ),
            (
                &["clone", "https://x/y.git"],
                "repo.clone",
                "cloned https://x/y.git",
            ),
            (&["sync"], "repo.sync", "fetched the store"),
            (
                &["projects", "new", "web"],
                "project.create",
                "made project web",
            ),
            (
                &["projects", "rm", "web"],
                "project.delete",
                "deleted project web",
            ),
            (
                &["install-shell"],
                "shell.install",
                "installed shell integration",
            ),
            (
                &["watch", "install"],
                "watch.install",
                "installed the GitHub watcher",
            ),
            (
                &["watch", "uninstall"],
                "watch.install",
                "removed the GitHub watcher",
            ),
            (
                &["manager", "grant", "m", "task.send,worktree.add"],
                "task.grant",
                "set task m's grant to task.send, worktree.add",
            ),
            (
                &["manager", "grant", "m", "--none"],
                "task.grant",
                "set task m's grant to nothing",
            ),
            (
                &["manager", "budget", "m", "+1h,20turns"],
                "task.grant",
                "changed task m's budget by +1h,20turns",
            ),
            (
                &["manager", "budget", "m", "=90m"],
                "task.grant",
                "changed task m's budget by =90m",
            ),
            (&["manager", "pause", "m"], "task.stop", "paused task m"),
            (&["manager", "resume", "m"], "task.stop", "resumed task m"),
            (&["manager", "stop", "m"], "task.stop", "stopped task m"),
            (
                &["manager", "stop", "--all"],
                "task.stop",
                "stopped every task under the assistant",
            ),
        ];
        for (args, capability, action) in cases {
            assert_eq!(
                needs_of(args),
                (*capability, Some(action.to_string())),
                "{args:?}"
            );
            assert!(self::capability(capability).is_some(), "{capability}");
        }
        // Listing projects needs leave, but is not an action to log.
        assert_eq!(needs_of(&["projects", "ls"]), ("project.read", None));
        assert_eq!(needs_of(&["projects"]), ("project.read", None));
    }

    #[test]
    fn reads_and_plumbing_are_free_and_screens_are_for_people() {
        for args in [
            &["ls"][..],
            &["task", "ls"],
            &["task", "path", "x"],
            &["task", "prs"],
            &["task", "last", "x"],
            &["task", "last", "x", "-n", "3", "--json"],
            &["worktree", "ls"],
            &["prs"],
            &["notify", "hi"],
            &["task-hook", "Stop"],
            &["inbox", "watch", "--task", "x"],
            &["manager", "drain"],
            &["store-sync"],
            &["todo"],
            &["todo", "add", "x"],
            &["todo", "done", "1"],
            &["watch", "--once"],
            &["watch", "status"],
            &["watch"],
            &["manager", "ls"],
            &["manager", "ls", "--json"],
            &["manager", "show", "x"],
            &["setup", "status"],
        ] {
            assert_eq!(gate_of(args), Gate::Free, "{args:?}");
        }
        for args in [
            &["tasks"][..],
            &["explore"],
            &["exec", "api"],
            &["projects", "edit", "w"],
            &["chat"],
            &["chat", "--new", "plan"],
            &["task", "adopt", "api"],
            &["notify", "serve"],
            &["notify", "install"],
            &["notify", "uninstall"],
            &["notify", "setup", "slack"],
            &["notify", "setup", "ntfy"],
            &["notify", "test"],
            &["setup"],
            &["setup", "--new"],
            &["setup", "apply"],
            &["setup", "discard"],
        ] {
            assert_eq!(gate_of(args), Gate::Interactive, "{args:?}");
        }
        assert_eq!(gate(None, false), Gate::Interactive);
        let cli = crate::cli::Cli::try_parse_from(["plete", "projects"]).unwrap();
        assert_eq!(gate(cli.command.as_ref(), true), Gate::Interactive);
    }

    #[test]
    fn reporting_is_free() {
        for kind in ["progress", "done", "blocked", "question"] {
            assert_eq!(gate_of(&["report", kind, "x"]), Gate::Free, "{kind}");
        }
        // The library checks who holds a question, and the command who is
        // the user.
        for args in [
            &["report", "answer", "4", "x"][..],
            &["report", "escalate", "4"],
            &["report", "ls"],
        ] {
            assert_eq!(gate_of(args), Gate::Free, "{args:?}");
        }
        // plete's own kind is not the task's to send.
        assert!(crate::cli::Cli::try_parse_from(["plete", "report", "status", "x"]).is_err());
    }

    fn task(parent_id: Option<&str>) -> TaskRecord {
        TaskRecord {
            id: "t".into(),
            slug: "t".into(),
            name: "t".into(),
            project: None,
            kind: TaskKind::Work,
            state: crate::db::tasks::TaskState::Active,
            created_at: 0,
            last_activity: 0,
            parent_id: parent_id.map(Into::into),
            placement: crate::placement::Placement::Local,
            run_state: RunState::Run,
            run_state_by: None,
            max_children: None,
        }
    }

    #[test]
    fn the_task_a_caller_runs_under_says_who_it_is() {
        let child = task(Some("a"));
        assert_eq!(classify(Some(&child)), Caller::Node(child.clone()));
        let root = TaskRecord {
            kind: TaskKind::Assistant,
            ..task(None)
        };
        assert_eq!(classify(Some(&root)), Caller::Root);
        assert_eq!(classify(Some(&task(None))), Caller::User);
        assert_eq!(classify(None), Caller::User);
    }

    #[test]
    fn only_a_terminal_under_no_task_and_no_plete_pane_is_the_users() {
        let no = || false;
        assert!(at_terminal_of(None, None, false, no));
        assert!(at_terminal_of(None, Some(" "), false, no));
        // A top-level task's agent is the user to the gate, but not here;
        // and tmux is not asked once the answer is known.
        let unasked = || panic!("tmux asked");
        assert!(!at_terminal_of(Some(&task(None)), None, false, unasked));
        assert!(!at_terminal_of(None, Some("t"), false, unasked));
        assert!(!at_terminal_of(None, None, true, unasked));
        // An agent's own window with its environment cleared.
        assert!(!at_terminal_of(None, None, false, || true));
    }

    /// An index in a tempdir with the assistant, `w` and `sib` under it, and
    /// `top` with no parent.
    fn tree() -> (tempfile::TempDir, App, TaskRecord) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let app = App {
            config: config::load_or_create(&home).unwrap(),
            db: Database::open(&config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        let assistant = crate::assistant::ensure(&app).unwrap();
        for (slug, parent) in [("w", Some(&assistant.id)), ("sib", Some(&assistant.id))]
            .into_iter()
            .chain([("top", None)])
        {
            let task = TaskRecord {
                id: format!("{slug}-id"),
                slug: slug.into(),
                name: slug.into(),
                ..task(parent.map(String::as_str))
            };
            app.db.insert_task(&task).unwrap();
        }
        let w = app.db.get_task("w-id").unwrap().unwrap();
        (dir, app, w)
    }

    /// Insert `slug` of `kind` under `parent`, granted `grants`.
    fn add(
        app: &App,
        slug: &str,
        kind: TaskKind,
        parent: Option<&TaskRecord>,
        grants: &[&str],
    ) -> TaskRecord {
        let task = TaskRecord {
            id: format!("{slug}-id"),
            slug: slug.into(),
            name: slug.into(),
            kind,
            ..task(parent.map(|p| p.id.as_str()))
        };
        app.db.insert_task(&task).unwrap();
        app.db.set_grants(&task.id, grants).unwrap();
        task
    }

    fn every() -> Vec<&'static str> {
        CAPABILITIES.iter().map(|c| c.name).collect()
    }

    /// What a default grant holds: every capability but those given by
    /// name only.
    fn defaults() -> Vec<&'static str> {
        every()
            .into_iter()
            .filter(|c| !config::NAMED_ONLY.contains(c))
            .collect()
    }

    fn sorted(mut list: Vec<&'static str>) -> Vec<&'static str> {
        list.sort();
        list
    }

    fn run_as(app: &App, caller: &Caller, args: &[&str], terminal: bool) -> Result<()> {
        let cli =
            crate::cli::Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied()))
                .unwrap_or_else(|e| panic!("{args:?}: {e}"));
        authorize_as(app, caller, cli.command.as_ref(), terminal).map(|_| ())
    }

    fn node_of(app: &App, w: &TaskRecord, args: &[&str], terminal: bool) -> Result<()> {
        run_as(app, &Caller::Node(w.clone()), args, terminal)
    }

    #[test]
    fn the_default_grant_is_every_capability_yet_cut_by_the_assistants_allow() {
        let (_dir, mut app, _w) = tree();
        let policy = app.config.manager_policy().unwrap();
        for manager_grant in [false, true] {
            assert_eq!(default_grant(manager_grant, &policy), defaults());
        }
        app.config.assistant.allow = vec!["task.create".into(), "pr.merge".into()];
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(&app, "m", TaskKind::Work, Some(&root), &every());
        let k = add(&app, "k", TaskKind::Work, Some(&m), &every());
        // `issue.create` is on for the assistant without being listed, and the
        // grants here name it (`every`), so these hold it.
        let want = sorted(
            crate::config::ASSISTANT_DEFAULT_ON
                .iter()
                .copied()
                .chain(["pr.merge"])
                .collect(),
        );
        assert_eq!(sorted(effective(&app, &m).unwrap()), want);
        assert_eq!(sorted(effective(&app, &k).unwrap()), want);
    }

    #[test]
    fn effective_is_the_grant_cut_by_every_list_above_it() {
        let partial = ["task.create", "worktree.add"];
        for root in [Vec::new(), partial.to_vec(), every()] {
            let (_dir, mut app, _w) = tree();
            app.config.assistant.allow = root.iter().map(|c| c.to_string()).collect();
            let root_row = crate::assistant::ensure(&app).unwrap();
            // The default-on capabilities are held whatever it lists.
            let mut root = root.clone();
            for on in crate::config::ASSISTANT_DEFAULT_ON {
                if !root.contains(on) {
                    root.push(on);
                }
            }
            assert_eq!(
                sorted(effective(&app, &root_row).unwrap()),
                sorted(root.clone())
            );
            let mut parent = root_row;
            for depth in 1..=3 {
                let m = add(
                    &app,
                    &format!("m{depth}"),
                    TaskKind::Work,
                    Some(&parent),
                    &every(),
                );
                assert_eq!(
                    sorted(effective(&app, &m).unwrap()),
                    sorted(root.clone()),
                    "depth {depth}"
                );
                parent = m;
            }
        }

        let (_dir, mut app, _w) = tree();
        app.config.assistant.allow = vec!["task.create".into(), "task.send".into()];
        // Only these two, for the cut below.
        app.config.assistant.deny = crate::config::ASSISTANT_DEFAULT_ON
            .iter()
            .filter(|c| !["task.create", "task.send", "issue.create"].contains(c))
            .map(|c| c.to_string())
            .collect();
        let root = crate::assistant::ensure(&app).unwrap();
        let m1 = add(&app, "m1", TaskKind::Work, Some(&root), &every());
        let m2 = add(
            &app,
            "m2",
            TaskKind::Work,
            Some(&m1),
            &["task.create", "task.delete"],
        );
        let m3 = add(&app, "m3", TaskKind::Work, Some(&m2), &every());
        assert_eq!(effective(&app, &m3).unwrap(), ["task.create"]);
        assert_eq!(
            crate::manager::tree_path(&app, &m3).unwrap(),
            "assistant/m1/m2/m3"
        );
        // Cut in the middle, by the nearest that lacks it; above it, the
        // assistant's list; not granted, or held, not cut at all.
        assert_eq!(
            cut_by(&app, &m3, "task.send").unwrap().as_deref(),
            Some("task m2")
        );
        let cut = cut_by(&app, &m3, "task.delete").unwrap().unwrap();
        assert!(cut.contains("[assistant] allow"), "{cut}");
        assert_eq!(cut_by(&app, &m3, "task.create").unwrap(), None);
        assert_eq!(cut_by(&app, &m2, "task.send").unwrap(), None);

        // A name plete does not know is dropped.
        app.db
            .set_grants(&m1.id, &["bogus", "task.create"])
            .unwrap();
        assert_eq!(effective(&app, &m1).unwrap(), ["task.create"]);

        // A worker passes on what it holds, as a manager does.
        let w = add(&app, "wk", TaskKind::Work, Some(&root), &["task.send"]);
        let under = add(&app, "under", TaskKind::Work, Some(&w), &every());
        assert_eq!(effective(&app, &under).unwrap(), ["task.send"]);
        assert_eq!(cut_by(&app, &under, "task.send").unwrap(), None);
        assert_eq!(
            cut_by(&app, &under, "task.create").unwrap().as_deref(),
            Some("task wk")
        );
        // Nor is a task outside the tree anything.
        let top = app.db.get_task("top-id").unwrap().unwrap();
        let below_top = add(&app, "below-top", TaskKind::Work, Some(&top), &every());
        assert!(effective(&app, &top).unwrap().is_empty());
        assert!(effective(&app, &below_top).unwrap().is_empty());

        // A parent that is gone fails closed.
        let index = rusqlite::Connection::open(config::index_path(&app.home)).unwrap();
        index
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DELETE FROM tasks WHERE id = 'm2-id';",
            )
            .unwrap();
        assert!(effective(&app, &m3).is_err());
        assert!(task_deny(&app, &m3).is_err());
    }

    fn policy(app: &App) -> ManagerPolicy {
        app.config.manager_policy().unwrap()
    }

    #[test]
    fn a_grant_is_what_both_the_parent_and_the_granter_hold() {
        let (_dir, mut app, _w) = tree();
        app.config.assistant.allow = ["task.create", "task.send", "worktree.add", "pr.merge"]
            .map(String::from)
            .to_vec();
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(
            &app,
            "m",
            TaskKind::Work,
            Some(&root),
            &["task.create", "pr.merge"],
        );
        let w = add(&app, "wk", TaskKind::Work, Some(&m), &[]);
        fn grant(
            app: &App,
            by: &Caller,
            parent: &TaskRecord,
            manager_grant: bool,
            asked: Option<&[&str]>,
        ) -> Result<Grant> {
            let asked: Option<Vec<String>> =
                asked.map(|list| list.iter().map(|c| c.to_string()).collect());
            check_grant(
                app,
                by,
                parent,
                manager_grant,
                asked.as_deref(),
                &policy(app),
            )
        }
        let refused = |by: &Caller, parent: &TaskRecord, asked: &[&str]| {
            grant(&app, by, parent, false, Some(asked))
                .unwrap_err()
                .to_string()
        };

        let message = refused(&Caller::Root, &root, &["bogus"]);
        assert!(message.contains("bogus"), "{message}");
        let message = refused(&Caller::Root, &root, &["task.delete"]);
        assert!(message.contains("`task.delete`"), "{message}");
        assert!(message.contains("[assistant] allow"), "{message}");
        let message = refused(&Caller::User, &m, &["task.send"]);
        assert!(
            message.contains("`task.send`") && message.contains("its parent, task m,"),
            "{message}"
        );
        // A task with a parent grants nothing above its own list.
        let message = refused(&Caller::Node(w.clone()), &m, &["task.create"]);
        assert!(message.contains("task wk does not hold it"), "{message}");

        // Nothing asked: the default, uncut, which its ancestors cut
        // at every check.
        let default = grant(&app, &Caller::Root, &root, false, None).unwrap();
        assert_eq!(default.caps, defaults());
        assert!(default.held.is_empty());
        let default = grant(&app, &Caller::Root, &root, false, None).unwrap();
        assert_eq!(default.caps, defaults());
        app.config.managers = Some(config::ManagersConfig {
            manager_default: Some(vec!["task.create".into()]),
            ..Default::default()
        });
        let default = grant(&app, &Caller::Node(m.clone()), &m, true, None).unwrap();
        assert_eq!(default.caps, ["task.create"]);

        // Held only when named, and then said to be.
        let given = grant(&app, &Caller::Root, &root, false, Some(&["task.send"])).unwrap();
        assert_eq!((given.caps, given.held), (vec!["task.send"], vec![]));
        let given = grant(
            &app,
            &Caller::Node(m.clone()),
            &m,
            false,
            Some(&["pr.merge", " task.create", "pr.merge"]),
        )
        .unwrap();
        assert_eq!(given.caps, ["pr.merge", "task.create"]);
        assert_eq!(given.held, ["pr.merge"]);
        // A capability `[managers] held` adds is held as the floor's are.
        app.config.managers = Some(config::ManagersConfig {
            held: Some(vec!["task.send".into()]),
            ..Default::default()
        });
        let given = grant(&app, &Caller::Root, &root, false, Some(&["task.send"])).unwrap();
        assert_eq!(
            (given.caps, given.held),
            (vec!["task.send"], vec!["task.send"])
        );
    }

    #[test]
    fn held_grants_are_logged_by_the_granter_and_announced_unless_the_user_made_them() {
        let (_dir, mut app, w) = tree();
        // Held grants are announced even with `[assistant] notify = false`,
        // which only the root's own actions follow (M9).
        app.config.assistant.notify = Some(false);
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(&app, "m", TaskKind::Work, Some(&root), &[]);
        let read = |log: &Path| -> Vec<ActionRecord> {
            std::fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        let announced = std::cell::RefCell::new(Vec::new());
        let announce = |e: Event| announced.borrow_mut().push(e.title);

        record_held_with(&app, &Caller::Root, &w, &["pr.merge"], &announce).unwrap();
        let root_log = read(&actions_log(&app.home));
        assert_eq!(root_log.len(), 1);
        assert_eq!(root_log[0].capability, "pr.merge");
        assert!(root_log[0].action.contains("task w"), "{root_log:?}");
        assert_eq!(*announced.borrow(), ["Assistant"]);

        record_held_with(
            &app,
            &Caller::Node(m.clone()),
            &w,
            &["task.delete"],
            &announce,
        )
        .unwrap();
        let own = read(&crate::tasks::task_dir(&app, &m).join("actions.log"));
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].capability, "task.delete");
        assert_eq!(*announced.borrow(), ["Assistant", "Manager m"]);
        assert_eq!(actions_log_for(&app, &root), actions_log(&app.home));

        record_held_with(&app, &Caller::User, &w, &["pr.merge"], &announce).unwrap();
        let root_log = read(&actions_log(&app.home));
        assert_eq!(root_log.len(), 2);
        assert!(root_log[1].action.ends_with("by user"), "{root_log:?}");
        assert_eq!(announced.borrow().len(), 2);
        // Nothing held, nothing written.
        record_held_with(&app, &Caller::Root, &w, &[], &announce).unwrap();
        assert_eq!(read(&actions_log(&app.home)).len(), 2);
    }

    /// The assistant holding everything, and under it:
    /// `m` (a manager) over `wk` and `m2`, `m2` over `fix-a`; `s` (a
    /// manager) over `fix-b`; and `top` outside the tree. Everyone is
    /// granted everything, so anything refused is out of reach.
    fn forest() -> (tempfile::TempDir, App) {
        let (dir, mut app, _w) = tree();
        app.config.assistant.allow = every().iter().map(|c| c.to_string()).collect();
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(&app, "m", TaskKind::Work, Some(&root), &defaults());
        add(&app, "wk", TaskKind::Work, Some(&m), &defaults());
        let m2 = add(&app, "m2", TaskKind::Work, Some(&m), &defaults());
        add(&app, "fix-a", TaskKind::Work, Some(&m2), &defaults());
        let s = add(&app, "s", TaskKind::Work, Some(&root), &defaults());
        add(&app, "fix-b", TaskKind::Work, Some(&s), &defaults());
        (dir, app)
    }

    /// Every verb with a target, as a command line naming `t`.
    fn verbs(t: &str) -> Vec<(Verb, Vec<String>)> {
        let line = |words: &[&str]| words.iter().map(|w| w.replace("{}", t)).collect();
        vec![
            (
                Verb::WorktreeAdd,
                line(&["worktree", "add", "r", "--task", "{}"]),
            ),
            (Verb::WorktreeLs, line(&["worktree", "ls", "--task", "{}"])),
            (
                Verb::WorktreePath,
                line(&["worktree", "path", "r", "--task", "{}"]),
            ),
            (Verb::TaskLast, line(&["task", "last", "{}"])),
            (Verb::TaskPath, line(&["task", "path", "{}"])),
            (Verb::TaskPrs, line(&["task", "prs", "{}"])),
            (Verb::TaskSend, line(&["task", "send", "{}", "hi"])),
            (Verb::TaskInterrupt, line(&["task", "interrupt", "{}"])),
            (Verb::TaskOpen, line(&["task", "open", "{}"])),
            (Verb::TaskArchive, line(&["task", "archive", "{}"])),
            (Verb::TaskUnarchive, line(&["task", "unarchive", "{}"])),
            (Verb::TaskDelete, line(&["task", "delete", "{}"])),
            (
                Verb::TaskDelete,
                line(&["task", "delete", "{}", "--reparent"]),
            ),
            (Verb::TaskResync, line(&["task", "resync", "{}"])),
            (Verb::TaskProject, line(&["task", "project", "{}", "none"])),
            (Verb::TaskParent, line(&["task", "parent", "{}", "none"])),
            (Verb::TaskWake, line(&["task", "wake", "{}", "15m"])),
            (Verb::TaskNew, line(&["task", "new", "x", "--parent", "{}"])),
            (
                Verb::ManagerNew,
                line(&["manager", "new", "x", "--parent", "{}"]),
            ),
            (Verb::ManagerShow, line(&["manager", "show", "{}"])),
            (
                Verb::ManagerGrant,
                line(&["manager", "grant", "{}", "task.send"]),
            ),
            (
                Verb::ManagerBudget,
                line(&["manager", "budget", "{}", "+1h"]),
            ),
            (Verb::ManagerPause, line(&["manager", "pause", "{}"])),
            (Verb::ManagerResume, line(&["manager", "resume", "{}"])),
            (Verb::ManagerStop, line(&["manager", "stop", "{}"])),
        ]
    }

    /// `plete manager stop --all` is the user's alone (M11), whatever the
    /// others hold.
    #[test]
    fn only_the_user_stops_everything() {
        let (_dir, app) = forest();
        let all = ["manager", "stop", "--all"];
        run_as(&app, &Caller::User, &all, false).unwrap();
        let e = run_as(&app, &Caller::Root, &all, false).unwrap_err();
        assert!(e.to_string().contains("only the user"), "{e}");
        let m = app.db.get_task("m-id").unwrap().unwrap();
        let e = node_of(&app, &m, &all, false).unwrap_err().to_string();
        assert!(
            e.contains("may not stop every task under the assistant"),
            "{e}"
        );
        assert!(e.contains("plete report"), "{e}");
        // One task, the assistant may stop.
        run_as(&app, &Caller::Root, &["manager", "stop", "m"], false).unwrap();
    }

    #[test]
    fn plete_read_is_named_only_and_bounded_by_its_parent() {
        assert!(capability("plete.read").is_some());
        assert!(config::NAMED_ONLY.contains(&"plete.read"));
        assert!(!config::HELD_FLOOR.contains(&"plete.read"));
        assert!(!defaults().contains(&"plete.read"));
        let (_dir, app) = forest();
        let policy = app.config.manager_policy().unwrap();
        assert!(!default_grant(false, &policy).contains(&"plete.read"));
        assert!(!default_grant(true, &policy).contains(&"plete.read"));
        let row = |slug: &str| app.db.get_task(&format!("{slug}-id")).unwrap().unwrap();
        let ask = vec!["plete.read".to_string()];
        // `m` does not hold it: it may not grant it, nor may anyone grant
        // it under `m`.
        assert!(check_grant(&app, &Caller::Root, &row("m"), false, Some(&ask), &policy).is_err());
        let mut with = defaults();
        with.push("plete.read");
        app.db.set_grants("m-id", &with).unwrap();
        check_grant(&app, &Caller::Root, &row("m"), false, Some(&ask), &policy).unwrap();
        // A grandchild holds it only while every ancestor does.
        app.db.set_grants("fix-a-id", &with).unwrap();
        assert!(!effective(&app, &row("fix-a"))
            .unwrap()
            .contains(&"plete.read"));
        app.db.set_grants("m2-id", &with).unwrap();
        assert!(effective(&app, &row("fix-a"))
            .unwrap()
            .contains(&"plete.read"));
        app.db.set_grants("m-id", &defaults()).unwrap();
        assert!(!effective(&app, &row("fix-a"))
            .unwrap()
            .contains(&"plete.read"));
        assert!(!reads_all(&app, &Caller::Node(row("fix-a"))).unwrap());
    }

    /// With `plete.read` a task reads any task's list, show, last, path and
    /// PRs, and `projects ls`; every write is still within its subtree.
    #[test]
    fn plete_read_reads_across_subtrees_and_writes_stay_in_the_subtree() {
        let (_dir, app) = forest();
        let row = |slug: &str| app.db.get_task(&format!("{slug}-id")).unwrap().unwrap();
        let m_without = Caller::Node(row("m"));
        let reads = |app: &App, caller: &Caller, args: &[&str]| run_as(app, caller, args, false);
        let read_lines: [&[&str]; 7] = [
            &["task", "ls"],
            &["task", "tree"],
            &["task", "show", "fix-b"],
            &["task", "last", "fix-b"],
            &["task", "path", "fix-b"],
            &["task", "prs", "fix-b"],
            &["projects", "ls"],
        ];
        // Without it: tasks outside the subtree, and `projects ls`, are refused.
        for args in &read_lines[2..] {
            assert!(reads(&app, &m_without, args).is_err(), "{args:?}");
        }
        assert!(resolve_read(
            &app,
            &m_without,
            &Target::Key {
                key: "fix-b".into(),
                exact: false
            }
        )
        .unwrap_err()
        .to_string()
        .contains("among task m and the tasks below it"));

        let mut with = defaults();
        with.push("plete.read");
        app.db.set_grants("m-id", &with).unwrap();
        let m = Caller::Node(row("m"));
        for args in read_lines {
            reads(&app, &m, args).unwrap_or_else(|e| panic!("{args:?}: {e:#}"));
        }
        // By slug and by the start of one, in another subtree.
        for key in ["fix-b", "fix", "s"] {
            let target = Target::Key {
                key: key.into(),
                exact: false,
            };
            let found = resolve_read(&app, &m, &target);
            match key {
                // `fix` starts `fix-a` and `fix-b`: ambiguous, as for the user.
                "fix" => assert!(found.is_err() || found.unwrap().slug.starts_with("fix")),
                _ => assert_eq!(found.unwrap().slug, key),
            }
        }
        assert!(lists(&app, &m, &row("fix-b")).unwrap());
        assert!(!lists(&app, &Caller::Node(row("s")), &row("fix-a")).unwrap());
        // Only a task reads beyond its subtree: not the assistant, not a review.
        assert!(!reads_all(&app, &Caller::Root).unwrap());

        // Every write on a task outside the subtree is still refused, and
        // each read verb alone widened.
        for (verb, args) in verbs("fix-b") {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let result = run_as(&app, &m, &args, false);
            match verb.is_read() {
                true => result.unwrap_or_else(|e| panic!("{args:?}: {e:#}")),
                false => {
                    let e = result.expect_err(&format!("{args:?}")).to_string();
                    assert!(e.contains(&format!("plete {}", verb.name())), "{e}");
                }
            }
        }
        // `task last` and `task show` find their task by `target_of`, which
        // is what the commands call: a holder reads another subtree's, and
        // the same task is refused to one without it.
        for verb in [Verb::TaskLast, Verb::ManagerShow, Verb::TaskPrs] {
            let key = Target::Key {
                key: "fix-b".into(),
                exact: false,
            };
            assert_eq!(target_of(&app, &m, verb, &key).unwrap().slug, "fix-b");
            assert!(target_of(&app, &Caller::Node(row("wk")), verb, &key).is_err());
        }
        let writes = Target::Key {
            key: "fix-b".into(),
            exact: false,
        };
        assert!(target_of(&app, &m, Verb::TaskSend, &writes).is_err());
        // Its own subtree is as before.
        run_as(&app, &m, &["task", "send", "wk", "hi"], false).unwrap();
        // Cut by an ancestor: reads refused again.
        app.db.set_grants("m-id", &defaults()).unwrap();
        app.db.set_grants("wk-id", &with).unwrap();
        assert!(run_as(
            &app,
            &Caller::Node(row("wk")),
            &["task", "show", "fix-b"],
            false
        )
        .is_err());
    }

    #[test]
    fn a_task_with_a_parent_reaches_only_its_subtree_and_reads_are_scoped_too() {
        let (_dir, app) = forest();
        let row = |slug: &str| app.db.get_task(&format!("{slug}-id")).unwrap().unwrap();
        // Who is below whom, written out rather than asked of the index.
        let below = |caller: &str, target: &str| match caller {
            "m" => ["wk", "m2", "fix-a"].contains(&target),
            "s" => target == "fix-b",
            _ => false,
        };
        // `fix` is the start of `fix-a` and `fix-b`, one in each subtree.
        let targets = [
            "m",
            "wk",
            "m2",
            "fix-a",
            "s",
            "fix-b",
            "assistant",
            "top",
            "fix",
        ];
        let in_reach = |verb: Verb, caller: &str, target: &str| {
            let target = match target {
                // Delete and `--parent` take a task named exactly.
                "fix" if matches!(verb, Verb::TaskDelete | Verb::TaskNew | Verb::ManagerNew) => {
                    return false
                }
                "fix" if caller == "m" => "fix-a",
                "fix" if caller == "s" => "fix-b",
                "fix" => return false,
                t => t,
            };
            let own = caller == target;
            let below = below(caller, target);
            // Written out per verb rather than asked of `Verb::reach`.
            match verb {
                Verb::WorktreeAdd | Verb::WorktreeLs | Verb::WorktreePath => own,
                Verb::TaskLast | Verb::TaskPath | Verb::TaskPrs | Verb::TaskWake => own || below,
                Verb::TaskSend
                | Verb::TaskInterrupt
                | Verb::TaskOpen
                | Verb::TaskArchive
                | Verb::TaskUnarchive
                | Verb::TaskDelete
                | Verb::TaskResync
                | Verb::TaskProject
                | Verb::TaskParent
                | Verb::ManagerShow
                | Verb::ManagerGrant
                | Verb::ManagerBudget
                | Verb::ManagerPause
                | Verb::ManagerResume
                | Verb::ManagerStop => below,
                Verb::TaskNew | Verb::ManagerNew => own || below,
            }
        };
        for caller in ["m", "wk", "s"] {
            let as_node = Caller::Node(row(caller));
            for target in targets {
                for (verb, args) in verbs(target) {
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    let result = run_as(&app, &as_node, &args, false);
                    match in_reach(verb, caller, target) {
                        true => result.unwrap_or_else(|e| panic!("{caller} {args:?}: {e:#}")),
                        false => {
                            let e = result.expect_err(&format!("{caller} {args:?}")).to_string();
                            assert!(e.contains(&format!("plete {}", verb.name())), "{e}");
                            assert!(e.contains("plete report"), "{e}");
                        }
                    }
                }
            }
        }
        // A manager may not act on itself.
        for args in [
            &["task", "delete", "m"][..],
            &["task", "archive", "m"],
            &["task", "send", "m", "hi"],
            &["manager", "grant", "m", "--none"],
            &["manager", "pause", "m"],
            &["manager", "stop", "m"],
        ] {
            let e = node_of(&app, &row("m"), args, false)
                .unwrap_err()
                .to_string();
            // The tree verbs are named as `plete task` has them.
            assert!(e.contains(&format!("plete task {}", args[1])), "{e}");
            assert!(e.contains("plete report"), "{e}");
        }
        // Sideways messages say why.
        let e = node_of(&app, &row("wk"), &["task", "send", "fix-b", "hi"], false).unwrap_err();
        assert!(e.to_string().contains("never message each other"), "{e}");
        // A worker makes tasks under itself, as a manager does.
        node_of(&app, &row("wk"), &["task", "new", "x"], false).unwrap();
        node_of(&app, &row("m"), &["task", "new", "x"], false).unwrap();

        // The user and the assistant reach any task, but the `plete manager`
        // verbs (but `new`) only a task under the assistant.
        for caller in [Caller::User, Caller::Root] {
            for target in targets {
                for (verb, args) in verbs(target) {
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    let result = run_as(&app, &caller, &args, false);
                    let tree_node = !["assistant", "top", "fix"].contains(&target);
                    // `manager new` names a parent, which may be the
                    // assistant; whether it may have one is for the command.
                    let manager_verb = verb.reach() == Reach::Tree;
                    match !manager_verb || tree_node {
                        true => result.unwrap_or_else(|e| panic!("{caller:?} {args:?}: {e:#}")),
                        false => {
                            let e = result.expect_err(&format!("{caller:?} {args:?}"));
                            assert!(e.to_string().contains(&format!("plete {}", verb.name())));
                        }
                    }
                }
            }
        }

        // Not even on the assistant itself.
        for args in [
            &["manager", "show", "assistant"][..],
            &["manager", "grant", "assistant", "--none"],
        ] {
            let e = run_as(&app, &Caller::Root, args, false).unwrap_err();
            assert!(
                e.to_string().contains(&format!("plete task {}", args[1])),
                "{e}"
            );
        }

        // Lists show a task with a parent itself and what is below it.
        for (caller, sees) in [
            ("m", &["m", "wk", "m2", "fix-a"][..]),
            ("wk", &["wk"]),
            ("s", &["s", "fix-b"]),
        ] {
            let as_node = Caller::Node(row(caller));
            for args in [&["task", "ls"][..], &["manager", "ls"]] {
                run_as(&app, &as_node, args, false).unwrap();
            }
            let mut listed: Vec<String> = Vec::new();
            for task in app.db.list_tasks(None).unwrap() {
                if lists(&app, &as_node, &task).unwrap() {
                    listed.push(task.slug);
                }
            }
            listed.sort();
            let mut sees: Vec<String> = sees.iter().map(|s| s.to_string()).collect();
            sees.sort();
            assert_eq!(listed, sees, "{caller}");
        }
        let all = app.db.list_tasks(None).unwrap();
        for caller in [Caller::User, Caller::Root] {
            assert!(all.iter().all(|t| lists(&app, &caller, t).unwrap()));
        }
    }

    #[test]
    fn a_node_uses_only_what_its_grant_holds_once_cut() {
        let (_dir, mut app, _w) = tree();
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(
            &app,
            "m",
            TaskKind::Work,
            Some(&root),
            &["task.send", "task.archive"],
        );
        let kid = add(&app, "kid", TaskKind::Work, Some(&m), &["worktree.add"]);
        let send = ["task", "send", "kid", "hi"];
        // In its grant, but the assistant lacks it.
        app.config.assistant.deny = vec!["task.send".into()];
        let e = node_of(&app, &m, &send, false).unwrap_err().to_string();
        assert!(
            e.contains("`task.send`") && e.contains("[assistant] allow"),
            "{e}"
        );
        app.config.assistant.deny.clear();
        app.config.assistant.allow = every().iter().map(|c| c.to_string()).collect();
        let done = authorize_as(
            &app,
            &Caller::Node(m.clone()),
            cli_of(&send).as_ref(),
            false,
        )
        .unwrap()
        .unwrap();
        // Logged in its own log, unannounced.
        assert_eq!(
            done.log,
            crate::tasks::task_dir(&app, &m).join("actions.log")
        );
        assert!(done.notify.is_none());
        // Not in its grant: its parent sets that.
        let e = node_of(&app, &m, &["task", "delete", "kid"], false).unwrap_err();
        assert!(e.to_string().contains("not in its grant"), "{e}");
        // Cut by its parent, a manager.
        app.db
            .set_grants(&kid.id, &["worktree.add", "task.send"])
            .unwrap();
        node_of(
            &app,
            &kid,
            &["worktree", "add", "r", "--task", "kid"],
            false,
        )
        .unwrap_err();
        app.db.set_grants(&m.id, &["worktree.add"]).unwrap();
        node_of(
            &app,
            &kid,
            &["worktree", "add", "r", "--task", "kid"],
            false,
        )
        .unwrap();
        // Reads need nothing.
        node_of(&app, &kid, &["task", "last", "kid"], false).unwrap();
    }

    fn cli_of(args: &[&str]) -> Option<Commands> {
        crate::cli::Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn a_node_adds_worktrees_to_itself_only_when_its_parent_may() {
        let (_dir, mut app, w) = tree();
        app.db.set_grants(&w.id, &["worktree.add"]).unwrap();
        let add = ["worktree", "add", "r", "--task", "w"];
        app.config.assistant.deny = vec!["worktree.add".into()];
        let refused = node_of(&app, &w, &add, false).unwrap_err().to_string();
        assert!(refused.contains("`worktree.add`"), "{refused}");
        assert!(refused.contains("[assistant] allow"), "{refused}");

        app.config.assistant.deny.clear();
        app.config.assistant.allow = vec!["worktree.add".into()];
        node_of(&app, &w, &add, false).unwrap();
        for other in ["sib", "top"] {
            let refused = node_of(&app, &w, &["worktree", "add", "r", "--task", other], false)
                .unwrap_err()
                .to_string();
            assert!(refused.contains("only on itself"), "{other}: {refused}");
        }
        // Without a grant, its parent's list is not enough.
        app.db.set_grants(&w.id, &[]).unwrap();
        assert!(node_of(&app, &w, &add, false).is_err());
    }

    #[test]
    fn a_node_may_not_change_anything_else_whatever_its_parent_holds() {
        let (_dir, mut app, w) = tree();
        app.config.assistant.allow = every().iter().map(|c| c.to_string()).collect();
        app.db.set_grants(&w.id, &defaults()).unwrap();
        let refused: &[&[&str]] = &[
            &["worktree", "rm", "r", "--task", "w"],
            &["task", "send", "sib", "x"],
            &["task", "send", "assistant", "x"],
            &["task", "interrupt", "sib"],
            &["task", "archive", "sib"],
            &["task", "unarchive", "sib"],
            &["task", "delete", "sib"],
            &["task", "open", "sib"],
            &["task", "resync", "sib"],
            &["task", "project", "sib", "none"],
            &["task", "parent", "sib", "none"],
            &["task", "wake", "sib", "15m"],
            &["task", "last", "sib"],
            &["task", "path", "top"],
            &["task", "prs", "sib"],
            &["worktree", "ls", "--task", "sib"],
            &["worktree", "path", "r", "--task", "sib"],
            &["task", "new", "x", "--parent", "sib"],
            &["sync"],
            &["review", "42"],
            &["projects", "new", "p"],
            &["projects", "ls"],
            &["import"],
            &["install-shell"],
            &["watch", "install"],
            &["todo", "add", "x"],
            &["todo", "ls"],
            &["review-job", "s"],
            &["budget", "classify", "x", "--level", "80"],
            &["tasks"],
        ];
        for args in refused {
            let message = node_of(&app, &w, args, false).unwrap_err().to_string();
            assert!(message.contains("plete report"), "{args:?}: {message}");
        }
        for args in [
            &["task", "send", "sib", "x"][..],
            &["task", "interrupt", "sib"],
        ] {
            let refused = node_of(&app, &w, args, false).unwrap_err();
            assert!(
                refused.to_string().contains("never message each other"),
                "{refused}"
            );
        }

        let allowed: &[&[&str]] = &[
            &["ls"],
            &["prs"],
            &["task", "ls"],
            &["task", "last", "w"],
            &["task", "path", "w"],
            &["task", "prs"],
            &["worktree", "ls"],
            &["worktree", "path", "r"],
            &["report", "done", "x"],
            &["notify", "t"],
            &["watch", "status"],
            &["task-hook", "Stop"],
            // Held, so only ever granted by name.
            &["pr", "merge", "42"],
            // Into the store, as `worktree add` may clone.
            &["clone", "https://example.com/a/b"],
        ];
        for args in allowed {
            node_of(&app, &w, args, false).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        }
        // A person at the worker's terminal still gets the screen.
        node_of(&app, &w, &["tasks"], true).unwrap();
    }

    /// Every command path clap knows, as the words that name it.
    fn command_paths() -> Vec<Vec<String>> {
        fn walk(cmd: &clap::Command, at: Vec<String>, out: &mut Vec<Vec<String>>) {
            for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
                let mut path = at.clone();
                path.push(sub.get_name().to_string());
                if !sub.is_subcommand_required_set() || !sub.has_subcommands() {
                    out.push(path.clone());
                }
                walk(sub, path, out);
            }
        }
        let mut out = Vec::new();
        walk(
            &<crate::cli::Cli as clap::CommandFactory>::command(),
            Vec::new(),
            &mut out,
        );
        out
    }

    #[test]
    fn every_command_says_what_a_node_may_run_it_on_or_is_refused_to_one() {
        let (_dir, app, w) = tree();
        // One invocation of every command, and whether a task with a
        // parent may run it on something (listed in `node_scope`).
        let samples: &[(&[&str], bool)] = &[
            (&["clone", "u"], true),
            (&["import"], false),
            (&["ls"], true),
            (&["explore"], true),
            (&["prs"], true),
            (&["review", "1"], false),
            (&["review", "open", "x"], false),
            (&["review", "diff", "x"], false),
            (&["review", "explore", "x"], false),
            (&["pr", "merge", "1"], true),
            (&["review-job", "s"], true),
            (&["budget", "classify", "x", "--level", "80"], true),
            (&["sync"], false),
            (&["store-sync"], true),
            (&["tasks"], true),
            (&["chat"], true),
            // `refresh` and `clear` are in `node_only`'s hands.
            (&["warmup"], true),
            (&["warmup", "ls"], true),
            (&["warmup", "show", "p", "s"], true),
            (&["warmup", "refresh", "p"], true),
            (&["warmup", "clear"], true),
            (&["warmup", "build", "p", "s"], true),
            (&["todo"], true),
            (&["todo", "ls"], true),
            (&["todo", "add", "x"], true),
            (&["todo", "done", "1"], true),
            (&["todo", "rm", "1"], true),
            (&["task", "new", "x"], true),
            (&["task", "ls"], true),
            (&["task", "open", "x"], true),
            (&["task", "send", "x", "m"], true),
            (&["task", "interrupt", "x"], true),
            (&["task", "restart", "x"], true),
            (&["task", "adopt", "x"], false),
            (&["task", "quiet", "x"], false),
            (&["task", "notify", "x", "on"], false),
            (&["task", "archive", "x"], true),
            (&["task", "unarchive", "x"], true),
            (&["task", "delete", "x"], true),
            (&["task", "path", "x"], true),
            (&["task", "prs"], true),
            (&["task", "last", "x"], true),
            (&["task", "resync", "x"], true),
            (&["task", "project", "x", "none"], true),
            (&["task", "parent", "x", "none"], true),
            (&["task", "wake", "x"], true),
            (&["task", "wake", "x", "15m"], true),
            (&["agents"], true),
            (&["agents", "ls"], true),
            (&["agents", "show", "planner"], true),
            (&["agents", "new", "x"], false),
            (&["agents", "edit", "x"], false),
            (&["manager", "new", "x"], true),
            (&["manager", "ls"], true),
            (&["task", "tree"], true),
            (&["task", "show", "x"], true),
            (&["task", "grant", "x", "--none"], true),
            (&["task", "budget", "x", "+1h"], true),
            (&["task", "pause", "x"], true),
            (&["task", "resume", "x"], true),
            (&["task", "stop", "x"], true),
            (&["manager", "show", "x"], true),
            (&["manager", "grant", "x", "--none"], true),
            (&["manager", "budget", "x", "+1h"], true),
            (&["manager", "pause", "x"], true),
            (&["manager", "resume", "x"], true),
            (&["manager", "stop", "x"], true),
            // Refused to a task with a parent before its scope is asked.
            (&["manager", "stop", "--all"], true),
            (&["manager", "drain"], true),
            (&["projects"], false),
            (&["projects", "ls"], false),
            (&["projects", "new", "p"], false),
            (&["projects", "edit", "p"], false),
            (&["projects", "rm", "p"], false),
            (&["task-hook", "Stop"], true),
            (&["task-startup", "x"], true),
            (&["inbox", "watch", "--task", "x"], true),
            (&["worktree", "add", "r"], true),
            (&["worktree", "ls"], true),
            (&["worktree", "rm", "r"], false),
            (&["worktree", "path", "r"], true),
            (&["path", "r"], true),
            (&["exec", "r"], true),
            (&["watch"], true),
            (&["watch", "install"], false),
            (&["watch", "uninstall"], false),
            (&["watch", "status"], true),
            (&["doctor", "wake"], false),
            (&["doctor", "rename"], false),
            (&["alias", "install"], false),
            (&["alias", "status"], false),
            (&["alias", "uninstall"], false),
            (&["migrate-home"], false),
            (&["setup"], false),
            (&["setup", "status"], true),
            (&["setup", "apply"], false),
            (&["setup", "discard"], false),
            (&["notify", "t"], true),
            (&["notify", "install-link"], false),
            (&["notify", "uninstall-link"], false),
            (&["open", "plete://task/x"], false),
            (&["notify", "serve"], false),
            (&["notify", "install"], false),
            (&["notify", "uninstall"], false),
            (&["notify", "setup", "slack"], false),
            (&["notify", "setup", "ntfy"], false),
            (&["notify", "test"], false),
            (&["notify", "slack-manifest"], false),
            (&["report", "done", "x"], true),
            (&["report", "progress", "x"], true),
            (&["report", "blocked", "x"], true),
            (&["report", "question", "x"], true),
            (&["report", "answer", "4", "x"], true),
            (&["report", "escalate", "4"], true),
            (&["report", "ls"], true),
            (&["show", "r1"], true),
            (&["search", "retries"], true),
            (&["brief"], true),
            (&["init-shell"], true),
            (&["install-shell"], false),
            (&["completions", "zsh"], true),
            (&["complete", "x"], true),
        ];
        for path in command_paths() {
            assert!(
                samples.iter().any(|(args, _)| args
                    .starts_with(&path.iter().map(String::as_str).collect::<Vec<_>>())
                    && args.len() > path.len() - 1),
                "no sample of `plete {}`: add it, and decide its scope",
                path.join(" ")
            );
        }
        for (args, listed) in samples {
            let command = cli_of(args);
            assert_eq!(node_scope(command.as_ref()).is_some(), *listed, "{args:?}");
            if !listed {
                // Refused before anything else, reads and screens included.
                let e = node_of(&app, &w, args, true).unwrap_err().to_string();
                assert!(e.contains("no rule"), "{args:?}: {e}");
            }
        }
        assert_eq!(node_scope(None), Some(Scope::NoTarget));
    }

    #[test]
    fn only_what_is_allowed_passes() {
        let path = Path::new("/h/config.toml");
        let allow = vec!["task.create".to_string(), " task.send ".to_string()];
        assert!(refusal("task.create", &allow, path).is_none());
        assert!(refusal("task.send", &allow, path).is_none());
        let message = refusal("task.delete", &allow, path).unwrap();
        assert!(message.contains("may not delete tasks"), "{message}");
        assert!(message.contains("`task.delete`"), "{message}");
        assert!(message.contains("/h/config.toml"), "{message}");
        // A typo is pointed out rather than silently denying.
        let message = refusal("task.create", &["task.creat".into()], path).unwrap();
        assert!(
            message.contains("task.creat, which plete does not know"),
            "{message}"
        );
    }

    #[test]
    fn the_harness_pre_approves_exactly_the_allowed_commands() {
        let rules = allowed_commands(&["task.create".into(), "task.send".into(), "bogus".into()]);
        assert!(rules.contains(&"plete task new".to_string()));
        assert!(rules.contains(&"plete task send".to_string()));
        assert!(rules.contains(&"plete task interrupt".to_string()));
        assert!(rules.contains(&"plete task ls".to_string()));
        assert!(rules.contains(&"plete notify".to_string()));
        assert!(!rules
            .iter()
            .any(|r| r.contains("delete") || r.contains("archive")));
        assert!(!rules.contains(&"plete worktree".to_string()));
        assert!(rules.contains(&"plete todo".to_string()));
        assert!(!rules.iter().any(|r| r.starts_with("plete pr ")));
        assert_eq!(allowed_commands(&[]).len(), READ_ONLY.len() + OWN.len());
        // Merging is pre-approved only once allowed.
        let rules = allowed_commands(&["pr.merge".into()]);
        assert!(rules.contains(&"plete pr merge".to_string()));
    }

    /// `manager.grant` and `manager.stop`, in config and stored grants, are
    /// the names `task.grant` and `task.stop` had.
    #[test]
    fn the_old_tree_capability_names_still_work() {
        assert_eq!(capability("manager.grant").unwrap().name, "task.grant");
        assert_eq!(parse_capability(" manager.stop ").unwrap(), "task.stop");
        let path = Path::new("/c.toml");
        assert_eq!(refusal("task.stop", &["manager.stop".into()], path), None);
        assert!(refusal("task.grant", &["manager.stop".into()], path).is_some());
        let commands = allowed_commands(&["manager.grant".into()]);
        assert!(commands.contains(&"plete task grant".to_string()));
        assert!(commands.contains(&"plete manager budget".to_string()));
    }

    #[test]
    fn every_capability_command_is_one_it_gates() {
        for c in CAPABILITIES {
            for command in c.commands {
                let mut args: Vec<&str> = command.split(' ').skip(1).collect();
                // Enough arguments for clap to accept it.
                match c.name {
                    "task.send" if *command == "plete task send" => args.extend(["x", "hi"]),
                    "task.grant" if command.ends_with(" grant") => args.extend(["x", "task.send"]),
                    "task.grant" if command.ends_with(" parent") => args.extend(["x", "none"]),
                    "task.grant" => args.extend(["x", "+1h"]),
                    "task.resync" if command.ends_with(" project") => args.extend(["x", "none"]),
                    "worktree.add" | "worktree.rm" | "repo.clone" => args.push("x"),
                    "review.start" | "pr.merge" => args.push("1"),
                    "project.read" | "repo.sync" | "repo.import" | "shell.install"
                    | "watch.install" => {}
                    _ => args.push("x"),
                }
                assert_eq!(needs_of(&args).0, c.name, "{command}");
            }
        }
    }

    fn main_master() -> Vec<String> {
        FALLBACK_BRANCHES.map(str::to_string).to_vec()
    }

    #[test]
    fn every_gated_agent_is_denied_force_push_and_merge() {
        let every: Vec<&str> = CAPABILITIES.iter().map(|c| c.name).collect();
        for deny in [
            denied_commands(&main_master(), false),
            node_deny(&[], &main_master(), false),
            node_deny(&every, &main_master(), false),
        ] {
            for always in ALWAYS_DENY {
                assert!(deny.contains(&always.to_string()), "{always}: {deny:?}");
            }
            assert!(deny.contains(&"git push * main".to_string()), "{deny:?}");
            let mut unique = deny.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), deny.len(), "{deny:?}");
        }
    }

    /// The deny list as it was before `force_push` existed.
    fn old_denied(branches: &[String]) -> Vec<String> {
        let mut deny: Vec<String> = ALWAYS_DENY.iter().map(|d| d.to_string()).collect();
        for branch in branches {
            for pattern in [
                format!("git push * {branch}"),
                format!("git push * *:{branch}"),
                format!("git push * *heads/{branch}"),
            ] {
                if !deny.contains(&pattern) {
                    deny.push(pattern);
                }
            }
        }
        deny
    }

    #[test]
    fn force_push_allowed_drops_only_the_force_patterns() {
        let deny = denied_commands(&main_master(), true);
        for force in FORCE_DENY {
            assert!(!deny.contains(&force.to_string()), "{force}");
        }
        // Everything else stays, byte for byte and in order.
        let rest: Vec<String> = old_denied(&main_master())
            .into_iter()
            .filter(|d| !FORCE_DENY.contains(&d.as_str()))
            .collect();
        let plus: Vec<String> = main_master()
            .iter()
            .map(|b| format!("git push * +{b}"))
            .collect();
        let without_plus: Vec<String> =
            deny.iter().filter(|d| !plus.contains(d)).cloned().collect();
        assert_eq!(without_plus, rest);
        for p in &plus {
            assert!(deny.contains(p), "{p}");
        }
        for kept in [
            "git push --mirror",
            "git push * --mirror",
            "git push --all",
            "git push * --all",
            "git push --branches",
            "gh pr merge",
            "gh api *pulls/*/merge",
            "curl *pulls/*/merge",
            "gh repo edit",
            "gh secret",
            "gh api -X DELETE",
            "gh api --method=DELETE",
        ] {
            assert!(deny.contains(&kept.to_string()), "{kept}");
        }
        // A force push to a default branch is still matched by its branch.
        for branch in ["main", "master"] {
            for pattern in [
                format!("git push * {branch}"),
                format!("git push * *:{branch}"),
                format!("git push * *heads/{branch}"),
            ] {
                assert!(deny.contains(&pattern), "{pattern}");
            }
        }
    }

    #[test]
    fn force_push_denied_leaves_the_old_list_unchanged() {
        assert_eq!(
            denied_commands(&main_master(), false),
            old_denied(&main_master())
        );
        assert_eq!(node_deny(&[], &main_master(), false)[..5], ALWAYS_DENY[..5]);
    }

    #[test]
    fn the_switch_reaches_task_assistant_review_and_manager_lists() {
        let (_dir, mut app, w) = tree();
        app.config.permissions.guards = Some(true);
        for (force_push, denies_force) in [(None, false), (Some(true), false), (Some(false), true)]
        {
            app.config.permissions.force_push = force_push;
            let deny = task_deny(&app, &w).unwrap();
            assert_eq!(deny.contains(&"git push --force".to_string()), denies_force);
            assert!(deny.contains(&"git push * main".to_string()));
            let branches = default_branches(&app).unwrap();
            let guards = app.config.permissions.guards();
            let fp = app.config.permissions.force_push();
            let assistant = crate::runtime::assistant_hooks(
                "plete".into(),
                &app.config.assistant,
                guards,
                fp,
                &branches,
                "id",
                false,
            );
            assert_eq!(
                assistant.deny.contains(&"git push --force".to_string()),
                denies_force
            );
            let manager = crate::setup::agent::hooks(
                "plete".into(),
                "t",
                std::path::Path::new("/h"),
                &[],
                guards,
                fp,
                &branches,
                false,
            );
            assert_eq!(
                manager.deny.contains(&"git push --force".to_string()),
                denies_force
            );
            // A read-only review denies every push either way.
            app.config.review.read_only = Some(true);
            let review = ReviewRecord::new("rv".into(), "api-7".into(), "github.com/a/api", 7, 0);
            let deny = review_deny(&app, &review).unwrap();
            assert!(deny.contains(&"git push".to_string()));
            assert_eq!(deny.contains(&"git push --force".to_string()), denies_force);
            app.config.review.read_only = None;
        }
        // Without guards nothing is denied, whatever the switch says.
        app.config.permissions.guards = None;
        app.config.permissions.force_push = Some(false);
        let deny = task_deny(&app, &w).unwrap();
        assert!(!deny.contains(&"git push --force".to_string()));
        assert!(!deny.contains(&"git push * main".to_string()));
        assert!(crate::config::PermissionsConfig::default().force_push());
    }

    #[test]
    fn the_assistant_holds_the_approved_defaults_and_nothing_irreversible() {
        let mut config = crate::config::AssistantConfig::default();
        let mut held = config.effective_allow();
        held.sort();
        assert_eq!(
            held,
            [
                "issue.create",
                "project.read",
                "repo.clone",
                "review.start",
                "task.archive",
                "task.create",
                "task.send",
                "worktree.add"
            ]
        );
        for opt_in in [
            "pr.merge",
            "task.delete",
            "project.delete",
            "shell.install",
            "watch.install",
            "repo.import",
            "pr.review",
            "pr.comment",
        ] {
            assert!(!held.iter().any(|h| h == opt_in), "{opt_in}");
        }
        // The user's config still wins, both ways.
        config.deny = vec!["task.send".into()];
        config.allow = vec!["pr.merge".into()];
        let held = config.effective_allow();
        assert!(!held.iter().any(|h| h == "task.send"));
        assert!(held.iter().any(|h| h == "pr.merge"));
    }

    #[test]
    fn the_read_only_gh_commands_include_the_listing_ones_but_not_the_api() {
        for command in [
            "gh pr list",
            "gh pr status",
            "gh issue view",
            "gh issue list",
            "gh repo view",
        ] {
            assert!(GH_READ_ONLY.contains(&command), "{command}");
        }
        assert!(!GH_READ_ONLY.iter().any(|c| c.starts_with("gh api")));
        // None is denied by any pattern, whichever the switch says.
        for force_push in [true, false] {
            let deny = denied_commands(&main_master(), force_push);
            for command in GH_READ_ONLY {
                assert!(
                    !deny.iter().any(|d| command.starts_with(d.as_str())),
                    "{command}"
                );
            }
        }
    }

    #[test]
    fn comment_and_review_are_denied_unless_held() {
        let deny = node_deny(&[], &main_master(), false);
        for external in ["gh pr comment", "gh issue comment", "gh pr review"] {
            assert!(deny.contains(&external.to_string()), "{external}");
        }
        let deny = node_deny(&["pr.comment"], &main_master(), false);
        assert!(!deny.contains(&"gh pr comment".to_string()));
        assert!(!deny.contains(&"gh issue comment".to_string()));
        assert!(deny.contains(&"gh pr review".to_string()));
        // The assistant is never denied them: it asks the user at the prompt.
        assert!(!denied_commands(&main_master(), false)
            .iter()
            .any(|d| d.contains("comment") || d.contains("review")));
        // Held, the assistant runs them without asking.
        let allowed = allowed_commands(&["pr.comment".into()]);
        assert!(allowed.contains(&"gh pr comment".to_string()));
        assert!(allowed.contains(&"gh issue comment".to_string()));
        assert!(!allowed.contains(&"gh pr review".to_string()));
    }

    #[test]
    fn externals_are_not_plete_commands() {
        for c in CAPABILITIES {
            for external in c.external {
                assert!(!external.starts_with("plete "), "{external}");
            }
        }
    }

    #[test]
    fn no_command_is_both_allowed_and_denied() {
        let every: Vec<String> = CAPABILITIES.iter().map(|c| c.name.to_string()).collect();
        let mut allowed = allowed_commands(&every);
        allowed.extend(GH_READ_ONLY.iter().map(|c| c.to_string()));
        let denied = denied_commands(&main_master(), false);
        for a in &allowed {
            assert!(!denied.contains(a), "{a}");
            assert!(
                !denied.iter().any(|d| claude_match(d, a)),
                "{a} is pre-approved and denied"
            );
        }
        // A worker's pushes under `push = "branches"`, bare, against what
        // every task is denied; a manager is never given them.
        let denied = denied_commands(&main_master(), false);
        for a in PUSH_ALLOW {
            assert!(
                !denied.iter().any(|d| claude_match(d, a)),
                "{a} is pre-approved and denied"
            );
        }
    }

    #[test]
    fn default_branches_cover_every_repo_plus_main_master() {
        let (_dir, app, _w) = tree();
        for (id, branch) in [("a", "develop"), ("b", "main"), ("c", "develop")] {
            app.db
                .upsert_repo(&crate::db::RepoRecord {
                    id: id.into(),
                    trunk_path: format!("/store/{id}"),
                    remote_url: format!("https://example.com/o/{id}"),
                    default_branch: branch.into(),
                })
                .unwrap();
        }
        assert_eq!(
            default_branches(&app).unwrap(),
            ["develop", "main", "master"]
        );
    }

    #[test]
    fn default_branches_keep_main_master_and_the_most_used_up_to_the_cap() {
        let mut indexed: Vec<String> = (0..MAX_DEFAULT_BRANCHES)
            .map(|i| format!("rare-{i:02}"))
            .collect();
        indexed.extend(["develop", "develop", "trunk", "trunk", "main"].map(String::from));
        // However long: the settings go in a file, not on the command line.
        let long = "release/production-integration".to_string();
        indexed.extend(vec![long.clone(); 2]);
        let branches = most_used_branches(indexed.into_iter());
        assert_eq!(branches.len(), MAX_DEFAULT_BRANCHES);
        for kept in ["develop", "main", "master", "trunk", &long] {
            assert!(branches.contains(&kept.to_string()), "{branches:?}");
        }
        // Ties among the rare ones go by name.
        assert!(branches.contains(&"rare-00".to_string()), "{branches:?}");
        let last = format!("rare-{:02}", MAX_DEFAULT_BRANCHES - 1);
        assert!(!branches.contains(&last), "{branches:?}");
        let mut sorted = branches.clone();
        sorted.sort();
        assert_eq!(branches, sorted);
    }

    #[test]
    fn no_agent_is_denied_a_command_by_default_but_a_node_what_it_does_not_hold() {
        let (_dir, mut app, w) = tree();
        app.db
            .upsert_repo(&crate::db::RepoRecord {
                id: "d".into(),
                trunk_path: "/store/d".into(),
                remote_url: "https://example.com/o/d".into(),
                default_branch: "develop".into(),
            })
            .unwrap();
        let top = app.db.get_task("top-id").unwrap().unwrap();
        // Nothing for a top-level task, or a manager holding everything.
        app.config.assistant.allow = every().iter().map(|c| c.to_string()).collect();
        let root = crate::assistant::ensure(&app).unwrap();
        let m2 = add(&app, "m2", TaskKind::Work, Some(&root), &every());
        for task in [&top, &m2] {
            assert_eq!(task_deny(&app, task).unwrap(), Vec::<String>::new());
        }
        // A node is denied the externals of what it does not hold: the
        // harness half of the bound.
        let deny = task_deny(&app, &w).unwrap();
        for denied in ["gh pr comment", "gh pr review", "gh issue comment"] {
            assert!(deny.contains(&denied.to_string()), "{denied}: {deny:?}");
        }
        assert!(!deny.contains(&"gh pr merge".to_string()), "{deny:?}");
        assert!(!deny.contains(&"git push --force".to_string()), "{deny:?}");

        // `guards` puts the shared deny back, for the top-level task too.
        app.config.permissions.guards = Some(true);
        app.config.permissions.force_push = Some(false);
        let top_deny = task_deny(&app, &top).unwrap();
        assert_eq!(
            top_deny,
            denied_commands(
                &default_branches(&app).unwrap(),
                app.config.permissions.force_push()
            )
        );
        for denied in ["git push --force", "gh pr merge", "git push * develop"] {
            assert!(top_deny.contains(&denied.to_string()), "{denied}");
        }
        assert!(!top_deny.contains(&"gh pr comment".to_string()));
        let deny = task_deny(&app, &w).unwrap();
        for denied in [
            "gh pr merge",
            "gh pr comment",
            "gh pr review",
            "gh issue comment",
            "git push * master",
            "git push * develop",
        ] {
            assert!(deny.contains(&denied.to_string()), "{denied}: {deny:?}");
        }
    }

    /// A capability with commands plete never sees run is lifted from the
    /// deny list only while the task's grant holds it cut by every list
    /// above it, not by its own grant alone.
    #[test]
    fn a_granted_comment_is_lifted_only_while_every_list_above_holds_it() {
        let (_dir, mut app, _w) = tree();
        app.config.assistant.allow = vec!["pr.comment".into()];
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(&app, "m", TaskKind::Work, Some(&root), &["pr.comment"]);
        let w = add(&app, "w2", TaskKind::Work, Some(&m), &["pr.comment"]);
        let comment = "gh pr comment".to_string();
        assert!(!task_deny(&app, &w).unwrap().contains(&comment));
        // Its parent's grant no longer holds it.
        app.db.set_grants(&m.id, &[]).unwrap();
        assert!(task_deny(&app, &w).unwrap().contains(&comment));
        // Nor the root's list.
        app.db.set_grants(&m.id, &["pr.comment"]).unwrap();
        app.config.assistant.allow = Vec::new();
        assert!(task_deny(&app, &w).unwrap().contains(&comment));
    }

    /// A model of how Claude Code (2.1) matches the `Bash(…)` deny rules
    /// plete writes for `pattern` (see `deny_rules` in the Claude harness):
    /// `*` matches any run of characters, and a trailing ` *` also matches
    /// nothing, but only when it is the rule's one `*`. It is not Claude
    /// itself; docs/harnesses.md lists what to check by hand.
    fn claude_match(pattern: &str, command: &str) -> bool {
        fn glob(p: &[u8], c: &[u8]) -> bool {
            match p.split_first() {
                None => c.is_empty(),
                Some((b'*', rest)) => (0..=c.len()).any(|i| glob(rest, &c[i..])),
                Some((b, rest)) => c.first() == Some(b) && glob(rest, &c[1..]),
            }
        }
        crate::harness::claude::deny_rules(pattern)
            .iter()
            .any(|rule| {
                let rule = &rule["Bash(".len()..rule.len() - 1];
                let bare = rule
                    .strip_suffix(" *")
                    .filter(|_| rule.matches('*').count() == 1);
                glob(rule.as_bytes(), command.as_bytes())
                    || bare.is_some_and(|b| glob(b.as_bytes(), command.as_bytes()))
            })
    }

    #[test]
    fn the_deny_list_stops_force_pushes_and_merges_but_not_work() {
        let deny = node_deny(&[], &main_master(), false);
        let denied = |command: &str| deny.iter().any(|d| claude_match(d, command));
        for command in [
            "git push --force",
            "git push --force origin x",
            "git push origin x --force",
            "git push origin --force x",
            "git push --force-with-lease origin x --force",
            "git push --force-with-lease origin main",
            "git push -f",
            "git push origin x -f",
            "git push origin +x",
            "git push --mirror",
            "git push origin main",
            "git push -u origin main",
            "git push origin HEAD:main",
            "git push origin HEAD:refs/heads/main",
            "git push origin --mirror",
            "git push origin :main",
            "git push origin HEAD:refs/heads/master",
            "git push origin refs/heads/main",
            "git push origin heads/main",
            "git push origin HEAD:heads/master",
            "git push origin --delete main",
            "git push --all",
            "git push --all origin",
            "git push origin --all",
            "git push --branches origin",
            "git push origin --branches",
            "gh pr merge",
            "gh pr merge 3 --squash",
            "gh api -X PUT repos/o/r/pulls/3/merge",
            "gh api graphql -f query='mutation{mergePullRequest(input:{})}'",
            "gh api graphql -f query='mutation{enablePullRequestAutoMerge(input:{})}'",
            "gh api -X POST graphql -f query='mutation{mergePullRequest(input:{})}'",
            "gh api -H 'GraphQL-Features: x' graphql -f query='mutation{enablePullRequestAutoMerge(input:{})}'",
            "gh api graphql -f query='mutation{mergeBranch(input:{})}'",
            "gh api graphql -f query='mutation{enqueuePullRequest(input:{})}'",
            "curl -X PUT https://api.github.com/repos/o/r/pulls/3/merge",
            "gh api -X POST repos/o/r/merges -f base=main -f head=task-x",
            "curl -X POST https://api.github.com/repos/o/r/merges -d '{}'",
            "gh api repos/o/r/pulls/3/merge",
            "gh api /repos/o/r/merges --method POST -f base=main",
            "curl -X POST https://api.github.com/graphql -d '{\"query\":\"mutation{mergePullRequest(input:{})}\"}'",
            "curl https://api.github.com/graphql -d 'mutation{enablePullRequestAutoMerge(input:{})}'",
            "curl https://api.github.com/graphql -d 'mutation{mergeBranch(input:{})}'",
            "curl https://api.github.com/graphql -d 'mutation{enqueuePullRequest(input:{})}'",
            "gh pr comment 3 -b hi",
            "gh pr review 3 --approve",
            "gh repo edit --default-branch x",
            "gh secret set TOKEN",
            "gh secret list",
            "gh api -X DELETE repos/o/r",
            "gh api repos/o/r -X DELETE",
            "gh api repos/o/r/git/refs/heads/x -XDELETE",
            "gh api --method DELETE repos/o/r",
            "gh api repos/o/r --method=DELETE",
        ] {
            assert!(denied(command), "not denied: {command}");
        }
        for command in [
            "git push -u origin HEAD",
            "git push origin task-x",
            "git push origin main-fix",
            "git push origin refs/heads/main:refs/heads/task-x",
            "git push origin heads/main-fix",
            "git push --follow-tags",
            "git push --force-with-lease",
            "git push --force-with-lease origin task-x",
            "git push origin task-x --force-with-lease",
            "git push --force-with-lease=task-x:abc123 origin task-x",
            "git push --force-if-includes --force-with-lease origin task-x",
            "git push origin task-x --force-if-includes",
            "git push -u origin task-x --force-with-lease",
            "gh api repos/o/r -X GET",
            "gh secrets-tool",
            "gh pr create",
            "gh pr view 3",
            "gh pr checks 3",
            "plete pr merge 3",
            "git log main",
            "git commit -m 'gh pr merge later'",
            "rg 'gh pr merge'",
            "git stash push",
            "gh api graphql -f query='{viewer{login}}'",
            "curl https://api.github.com/graphql -d '{\"query\":\"{viewer{login}}\"}'",
            "gh api repos/acme/mergesort/pulls",
            "gh api repos/mergestat/mergestat/pulls/3",
            "gh api repos/o/r/contents/docs/merges.md",
            "gh api repos/o/r/pulls/3/comments -f path=src/merge.rs -f body=x",
            "curl https://api.github.com/repos/acme/mergesort/pulls",
        ] {
            assert!(!denied(command), "denied: {command}");
        }
        // Gaps an anchored pattern leaves, pinned so a change is noticed.
        // Branch protection is the real control.
        const KNOWN_GAPS: &[&str] = &[
            "git -C . push -f",
            "git -c a=b push --force",
            "sh -c 'git push --force'",
            "git push -uf origin x",
            "git push origin x --mirr",
            "git push origin \"HEAD:main\"",
            "git push origin 'refs/heads/*:refs/heads/*'",
            "gh pr --repo o/r merge 3",
            "gh api -X PATCH repos/o/r/git/refs/heads/main -f sha=abc",
            // Commits through the API, to the default branch when none is
            // named: denying them would refuse reads, or commits to the
            // task's own branch.
            "gh api -X PUT repos/o/r/contents/README.md -f message=x -f content=eA==",
            "gh api graphql -f query='mutation{createCommitOnBranch(input:{})}'",
            // Withheld commenting and reviewing, through the API rather than
            // `gh pr comment`/`gh pr review`: denying the endpoints would
            // refuse reading comments and reviews too.
            "gh api -X POST repos/o/r/pulls/3/reviews -f event=APPROVE",
            "gh api repos/o/r/issues/3/comments -f body=x",
            "gh api graphql -f query='mutation{addPullRequestReview(input:{})}'",
            // The destination implied, not named: on main, these push it.
            "git push origin HEAD",
            "git push origin @",
            // The mutation in a file, not on the command line.
            "gh api graphql -F query=@merge.graphql -F id=PR_x",
            "gh api graphql --input body.json",
            // The endpoint quoted, or with a query string: matching what
            // follows `merge` would refuse `repos/acme/mergesort` too.
            "curl -X PUT \"https://api.github.com/repos/o/r/pulls/3/merge\"",
            "gh api -X POST 'repos/o/r/merges' -f base=main",
            "gh api -X PUT repos/o/r/pulls/3/merge?x=1",
        ];
        for command in KNOWN_GAPS {
            assert!(!denied(command), "now denied, update the docs: {command}");
        }
    }

    #[test]
    fn records_are_one_line_each() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("assistant/actions.log");
        append(
            &log,
            "task.send",
            "messaged task x: a\nb",
            Outcome::Done,
            None,
        )
        .unwrap();
        append(&log, "task.delete", "deleted task y", Outcome::Denied, None).unwrap();
        append(
            &log,
            "task.archive",
            "archived task z",
            Outcome::Failed,
            Some("no"),
        )
        .unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        let records: Vec<ActionRecord> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].action, "messaged task x: a\nb");
        assert_eq!(records[1].outcome, Outcome::Denied);
        assert_eq!(records[2].error.as_deref(), Some("no"));
    }
    fn review_of(requested_by: Option<&str>) -> Caller {
        let mut review = ReviewRecord::new(
            "r-id".into(),
            "review-api-7".into(),
            "github.com/acme/api",
            7,
            0,
        );
        review.requested_by = requested_by.map(str::to_string);
        Caller::Review(Box::new(review))
    }

    /// A review's agent may read and, when a task asked for it, report: the
    /// same for every review, whoever asked, and nothing that changes
    /// anything.
    #[test]
    fn a_read_only_reviews_agent_reads_and_reports_only_to_a_task_that_asked() {
        let (_dir, mut app, _w) = tree();
        app.config.review.read_only = Some(true);
        let asked = review_of(Some("a-id"));
        let user_asked = review_of(None);
        for caller in [&asked, &user_asked] {
            for read in [&["ls"][..], &["prs"], &["path", "api"]] {
                run_as(&app, caller, read, false).unwrap();
            }
            for forbidden in [
                &["review", "7"][..],
                &["task", "new", "x"],
                &["task", "send", "w", "hi"],
                &["task", "archive", "w"],
                &["task", "open", "review-api-7"],
                &["worktree", "add", "api"],
                &["manager", "pause", "w"],
                &["notify", "hi"],
                &["todo"],
                &["clone", "https://github.com/acme/api"],
                &["pr", "merge", "7"],
                &["watch", "install"],
            ] {
                let e = run_as(&app, caller, forbidden, false).unwrap_err();
                assert!(
                    e.to_string().contains("may not run that"),
                    "{forbidden:?}: {e}"
                );
            }
        }
        // `plete report` only with a task to report to.
        run_as(&app, &asked, &["report", "done", "ok"], false).unwrap();
        let e = run_as(&app, &user_asked, &["report", "done", "ok"], false).unwrap_err();
        assert!(e.to_string().contains("no one to report to"), "{e}");
    }

    #[test]
    fn issue_create_is_an_external_capability_with_its_patterns() {
        let cap = capability("issue.create").unwrap();
        assert!(cap.commands.is_empty());
        assert_eq!(cap.external, ["gh issue create", "gh api *sub_issues*"]);
        assert_eq!(parse_capability(" issue.create ").unwrap(), "issue.create");
        let allowed = allowed_commands(&["issue.create".into()]);
        for pattern in cap.external {
            assert!(allowed.contains(&pattern.to_string()), "{allowed:?}");
        }
        assert!(!allowed_commands(&[]).contains(&"gh issue create".to_string()));
        // Not in a default grant, so a child must be given it by name.
        assert!(config::NAMED_ONLY.contains(&"issue.create"));
        let (_dir, app, _w) = tree();
        let policy = app.config.manager_policy().unwrap();
        assert!(!default_grant(false, &policy).contains(&"issue.create"));
        assert!(!default_grant(true, &policy).contains(&"issue.create"));
    }

    #[test]
    fn a_task_with_a_parent_is_denied_gh_issue_create_unless_it_holds_the_capability() {
        let (_dir, app, w) = tree();
        for pattern in ["gh issue create", "gh api *sub_issues*"] {
            let deny = task_deny(&app, &w).unwrap();
            assert!(deny.contains(&pattern.to_string()), "{deny:?}");
        }
        // Granted, and the assistant holds it by default: not denied.
        app.db.set_grants(&w.id, &["issue.create"]).unwrap();
        let deny = task_deny(&app, &w).unwrap();
        assert!(!deny.contains(&"gh issue create".to_string()), "{deny:?}");
        // A top-level task has no capability rules.
        let top = app.db.get_task("top-id").unwrap().unwrap();
        assert!(task_deny(&app, &top).unwrap().is_empty());
    }

    #[test]
    fn the_assistant_holds_issue_create_by_default_and_deny_removes_it() {
        let (_dir, mut app, _w) = tree();
        let held = |app: &App| root_list(app).contains(&"issue.create");
        assert!(held(&app), "on with no config");
        app.config.assistant.allow = vec!["task.create".into()];
        assert!(held(&app), "on beside other allows");
        app.config.assistant.deny = vec!["issue.create".into()];
        assert!(!held(&app), "deny removes the default");
        app.config.assistant.allow = vec!["issue.create".into()];
        assert!(!held(&app), "deny wins over allow");
        app.config.assistant.deny = vec![" issue.create ".into(), "nope".into()];
        assert!(!held(&app), "names are trimmed, unknown ones ignored");
        app.config.assistant.deny = vec!["task.create".into()];
        assert!(held(&app), "deny of another capability leaves it");
        assert!(!root_list(&app).contains(&"task.create"));
    }

    /// Every read of the assistant's list agrees: `effective`, `refusal`,
    /// the harness's pre-approved commands and a child's denied ones.
    #[test]
    fn deny_reaches_every_reader_of_the_assistants_list() {
        let (_dir, mut app, w) = tree();
        app.db.set_grants(&w.id, &["issue.create"]).unwrap();
        let root = crate::assistant::ensure(&app).unwrap();
        let path = config::config_path(&app.home);
        let hooks = |app: &App| {
            crate::runtime::assistant_hooks(
                "plete".into(),
                &app.config.assistant,
                false,
                true,
                &[],
                "id",
                false,
            )
        };
        // On by default.
        assert!(effective(&app, &root).unwrap().contains(&"issue.create"));
        assert!(effective(&app, &w).unwrap().contains(&"issue.create"));
        assert!(refusal(
            "issue.create",
            &app.config.assistant.effective_allow(),
            &path
        )
        .is_none());
        assert!(hooks(&app).allow.contains(&"gh issue create".to_string()));
        assert!(!task_deny(&app, &w)
            .unwrap()
            .contains(&"gh issue create".to_string()));
        // Denied: the assistant, its hooks, its refusal and a child it cut.
        app.config.assistant.deny = vec!["issue.create".into()];
        assert!(!effective(&app, &root).unwrap().contains(&"issue.create"));
        assert!(!effective(&app, &w).unwrap().contains(&"issue.create"));
        let message = refusal(
            "issue.create",
            &app.config.assistant.effective_allow(),
            &path,
        )
        .unwrap();
        assert!(message.contains("[assistant] deny"), "{message}");
        assert!(!hooks(&app).allow.contains(&"gh issue create".to_string()));
        assert!(task_deny(&app, &w)
            .unwrap()
            .contains(&"gh issue create".to_string()));
        assert_eq!(
            cut_by(&app, &w, "issue.create")
                .unwrap()
                .as_deref()
                .map(|c| c.starts_with("`[assistant] allow`")),
            Some(true)
        );
    }

    #[test]
    fn issue_create_is_bounded_by_the_parent() {
        let (_dir, app, _w) = tree();
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(&app, "m", TaskKind::Work, Some(&root), &["task.create"]);
        let k = add(&app, "k", TaskKind::Work, Some(&m), &["issue.create"]);
        // The parent lacks it, so the grandchild's grant is cut by it.
        assert!(!effective(&app, &k).unwrap().contains(&"issue.create"));
        assert_eq!(
            cut_by(&app, &k, "issue.create").unwrap().as_deref(),
            Some("task m")
        );
        app.db
            .set_grants(&m.id, &["task.create", "issue.create"])
            .unwrap();
        assert!(effective(&app, &k).unwrap().contains(&"issue.create"));
    }

    #[test]
    fn authorizing_an_issue_is_free_for_the_user_and_gated_for_agents() {
        let (_dir, mut app, w) = tree();
        let action = || "made an issue".to_string();
        assert!(authorize_issue_create(&app, &Caller::User, action())
            .unwrap()
            .is_none());
        assert!(authorize_issue_create(&app, &Caller::Root, action())
            .unwrap()
            .is_some());
        // A child without the grant is refused by its own grant; with it, it is not.
        let node = Caller::Node(w.clone());
        let e = authorize_issue_create(&app, &node, action())
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("`issue.create` is not in its grant"), "{e}");
        app.db.set_grants(&w.id, &["issue.create"]).unwrap();
        assert!(authorize_issue_create(&app, &node, action())
            .unwrap()
            .is_some());
        // The assistant denied it: refused, and its child is cut.
        app.config.assistant.deny = vec!["issue.create".into()];
        let e = authorize_issue_create(&app, &Caller::Root, action())
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("[assistant] deny"), "{e}");
        let e = authorize_issue_create(&app, &node, action())
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("cut by"), "{e}");
        let log = std::fs::read_to_string(actions_log(&app.home)).unwrap();
        assert!(
            log.contains("issue.create") && log.contains("denied"),
            "{log}"
        );
        // A review's agent may not.
        assert!(authorize_issue_create(&app, &review_of(None), action()).is_err());
    }

    /// Unless `[review] read_only`, a review's agent is gated like whoever
    /// asked for it: the assistant when no one did, a top-level task not at
    /// all, and fails closed when the task is gone.
    #[test]
    fn a_review_agent_is_gated_like_whoever_asked_for_it() {
        let (_dir, mut app, w) = tree();
        let new = ["worktree", "add", "api"];
        let none = review_of(None);
        let top = review_of(Some("top-id"));
        let node = review_of(Some("w-id"));
        let gone = review_of(Some("gone-id"));
        // As the assistant: `[assistant] allow` decides.
        app.config.assistant.deny = vec!["worktree.add".into()];
        let e = run_as(&app, &none, &new, false).unwrap_err();
        assert!(e.to_string().contains("[assistant] allow"), "{e}");
        app.config.assistant.deny.clear();
        app.config.assistant.allow = vec!["worktree.add".into()];
        run_as(&app, &none, &new, false).unwrap();
        // A top-level task's agent is ungated in plete, so is its review's.
        run_as(&app, &top, &new, false).unwrap();
        // A node's: only when its own grant holds it too.
        run_as(&app, &node, &new, false).unwrap_err();
        app.db.set_grants(&w.id, &["worktree.add"]).unwrap();
        run_as(&app, &node, &new, false).unwrap();
        // The task is gone: gated commands are refused, plain reads stay.
        let e = run_as(&app, &gone, &new, false).unwrap_err();
        assert!(e.to_string().contains("is gone"), "{e}");
        run_as(&app, &gone, &["ls"], false).unwrap();
        // What only the root may stays refused, and a report needs a task.
        for caller in [&none, &top, &node, &gone] {
            let e = run_as(&app, caller, &["todo"], false).unwrap_err();
            assert!(e.to_string().contains("may not"), "{e}");
        }
        run_as(&app, &node, &["report", "done", "ok"], false).unwrap();
        let e = run_as(&app, &none, &["report", "done", "ok"], false).unwrap_err();
        assert!(e.to_string().contains("no one to report to"), "{e}");
    }

    #[test]
    fn a_review_agent_is_denied_what_its_requesters_chain_does_not_hold() {
        let (_dir, mut app, w) = tree();
        let review = |by: Option<&str>| {
            let Caller::Review(review) = review_of(by) else {
                unreachable!()
            };
            review
        };
        // Nothing but what the chain withholds, and no guards.
        let deny = review_deny(&app, &review(None)).unwrap();
        assert!(deny.contains(&"gh pr comment".to_string()), "{deny:?}");
        assert!(!deny.contains(&"git push".to_string()), "{deny:?}");
        assert!(!deny.iter().any(|d| d.contains("gh pr merge")), "{deny:?}");
        app.config.assistant.allow = vec!["pr.comment".into()];
        let deny = review_deny(&app, &review(None)).unwrap();
        assert!(!deny.contains(&"gh pr comment".to_string()), "{deny:?}");
        // The requester's chain, not the root's list alone.
        app.db.set_grants(&w.id, &[]).unwrap();
        let deny = review_deny(&app, &review(Some("w-id"))).unwrap();
        assert!(deny.contains(&"gh pr comment".to_string()), "{deny:?}");
        // A top-level task is not gated, so nothing is withheld.
        assert!(review_deny(&app, &review(Some("top-id")))
            .unwrap()
            .is_empty());
        // A task that is gone holds nothing, whatever the root allows.
        let deny = review_deny(&app, &review(Some("gone-id"))).unwrap();
        assert!(deny.contains(&"gh pr comment".to_string()), "{deny:?}");
        // `guards` adds the shared deny.
        app.config.permissions.guards = Some(true);
        let deny = review_deny(&app, &review(None)).unwrap();
        assert!(deny.contains(&"gh pr merge".to_string()), "{deny:?}");
        assert!(deny.contains(&"git push * main".to_string()), "{deny:?}");
        assert!(!deny.contains(&"git push".to_string()), "{deny:?}");
    }

    /// The same deny rules and allowed commands for every review.
    #[test]
    fn a_read_only_review_agent_is_denied_what_a_worker_without_a_grant_is() {
        let (_dir, mut app, _w) = tree();
        app.config.review.read_only = Some(true);
        app.config.permissions.force_push = Some(false);
        let Caller::Review(review) = review_of(None) else {
            unreachable!()
        };
        let deny = review_deny(&app, &review).unwrap();
        for pattern in [
            "git push",
            "git push --force",
            "gh pr merge",
            "gh pr review",
            "gh pr comment",
            "gh api *pulls/*/reviews*",
        ] {
            assert!(deny.contains(&pattern.to_string()), "{pattern}: {deny:?}");
        }
        assert!(deny.iter().any(|d| d == "git push * main"), "{deny:?}");
    }

    /// A review job runs only a command `plete review` recorded on a review,
    /// once, as the runner it launched.
    #[test]
    fn a_review_job_runs_only_what_plete_recorded_for_its_runner() {
        use crate::db::reviews::{Job, ReviewRecord};
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("index.db")).unwrap();
        let review = ReviewRecord::new("r".into(), "r".into(), "github.com/acme/api", 7, 0);
        db.insert_review(&review).unwrap();
        // No review, and a review with no job: nothing to run.
        assert!(check_review_job(&db, "nobody", 10).is_err());
        let err = check_review_job(&db, "r", 10).unwrap_err();
        assert!(err.to_string().contains("no job"), "{err}");

        let job = Job {
            pr: 7,
            title: String::new(),
            head: "abc".into(),
            worktree: "/w".into(),
            command: "true".into(),
            env: Vec::new(),
            notify: false,
            log: "/l".into(),
            started_at: 1,
            pid: None,
            runner_start: None,
            finished_at: None,
            exit_code: None,
            lost: false,
        };
        // Pending, or this runner's.
        db.set_review_job("r", &job).unwrap();
        check_review_job(&db, "r", 10).unwrap();
        db.set_review_job_runner("r", 10, None).unwrap();
        check_review_job(&db, "r", 10).unwrap();
        // Another runner's, or one that has ended.
        assert!(check_review_job(&db, "r", 11).is_err());
        db.finish_review_job("r", 2, 0, None).unwrap();
        assert!(check_review_job(&db, "r", 10).is_err());
    }

    #[test]
    fn interrupting_the_assistant_needs_assistant_interrupt_down_the_chain() {
        let (_dir, mut app, _w) = tree();
        let root = crate::assistant::ensure(&app).unwrap();
        let m = add(
            &app,
            "mi",
            TaskKind::Work,
            Some(&root),
            &["assistant.interrupt"],
        );
        let w = add(
            &app,
            "wi",
            TaskKind::Work,
            Some(&m),
            &["assistant.interrupt"],
        );
        let bare = add(&app, "bi", TaskKind::Work, Some(&root), &["worktree.add"]);
        let may = |app: &App, caller: &Caller| may_interrupt(app, caller, "x").unwrap();
        // Cut by `[assistant] allow`, which does not list it.
        let e = may(&app, &Caller::Node(w.clone())).unwrap();
        assert!(e.contains("cut by `[assistant] allow`"), "{e}");
        app.config.assistant.allow = vec!["assistant.interrupt".into()];
        assert_eq!(may(&app, &Caller::Node(w.clone())), None);
        let e = may(&app, &Caller::Node(bare.clone())).unwrap();
        assert!(e.contains("not in its grant"), "{e}");
        // A manager that lacks it cuts it from the task below.
        app.db.set_grants(&m.id, &["worktree.add"]).unwrap();
        let e = may(&app, &Caller::Node(w.clone())).unwrap();
        assert!(e.contains("cut by"), "{e}");
        // Not gated, or the assistant itself.
        assert_eq!(may(&app, &Caller::User), None);
        assert!(may(&app, &Caller::Root).is_some());
        // Each use is logged in the sender's own log, refusals too.
        let log = std::fs::read_to_string(actions_log_for(&app, &w)).unwrap();
        let outcomes: Vec<Outcome> = log
            .lines()
            .map(|l| serde_json::from_str::<ActionRecord>(l).unwrap())
            .inspect(|r| assert_eq!(r.capability, "assistant.interrupt"))
            .map(|r| r.outcome)
            .collect();
        assert_eq!(outcomes, [Outcome::Denied, Outcome::Done, Outcome::Denied]);
    }

    /// `task parent` and `task project` are gated for an agent by what they
    /// change (`task.grant`, `task.resync`) and by who is moved, and each is
    /// logged in the agent's own `actions.log` when it ends; the user's runs
    /// are not gated, so not logged, like the other task verbs.
    #[test]
    fn moving_a_task_is_gated_by_its_capability_and_logged_for_an_agent() {
        let (_dir, mut app, w) = tree();
        app.config.assistant.allow = vec!["task.grant".into(), "task.resync".into()];
        let kid = add(&app, "kid", TaskKind::Work, Some(&w), &[]);
        app.db.set_grants(&w.id, &["worktree.add"]).unwrap();
        let run = |app: &App, caller: &Caller, args: &[&str]| {
            let cli = crate::cli::Cli::try_parse_from(
                std::iter::once("plete").chain(args.iter().copied()),
            )
            .unwrap();
            authorize_as(app, caller, cli.command.as_ref(), false)
        };
        let node = Caller::Node(w.clone());
        let parent = ["task", "parent", "kid", "w"];
        let project = ["task", "project", "kid", "none"];
        let e = run(&app, &node, &parent)
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("`task.grant` is not in its grant"), "{e}");
        let e = run(&app, &node, &project)
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("`task.resync` is not in its grant"), "{e}");
        // Not below it: out of reach, whatever it holds.
        app.db
            .set_grants(&w.id, &["task.grant", "task.resync"])
            .unwrap();
        let e = run(&app, &node, &["task", "parent", "sib", "w"])
            .err()
            .expect("refused")
            .to_string();
        assert!(e.contains("may run it only on the tasks below it"), "{e}");
        assert!(run(&app, &Caller::User, &parent).unwrap().is_none());
        for args in [&parent, &project] {
            run(&app, &node, args)
                .unwrap()
                .expect("gated")
                .finish(&Ok(()));
        }
        let log = std::fs::read_to_string(actions_log_for(&app, &w)).unwrap();
        let actions: Vec<(String, String)> = log
            .lines()
            .map(|l| serde_json::from_str::<ActionRecord>(l).unwrap())
            .map(|r| (r.capability, r.action))
            .collect();
        assert_eq!(
            actions,
            [
                (
                    "task.grant".to_string(),
                    "moved task kid under w".to_string()
                ),
                (
                    "task.resync".to_string(),
                    "moved task kid to project none".to_string()
                ),
            ]
        );
        drop(kid);
    }

    #[test]
    fn task_send_assistant_interrupt_checks_its_capability_itself() {
        assert_eq!(
            gate_of(&["task", "send", "assistant", "--interrupt", "hi"]),
            Gate::Free
        );
        assert!(matches!(
            gate_of(&["task", "send", "assistant", "hi"]),
            Gate::Needs {
                capability: "task.send",
                ..
            }
        ));
        assert!(matches!(
            gate_of(&["task", "send", "w", "--interrupt", "hi"]),
            Gate::Needs {
                capability: "task.send",
                ..
            }
        ));
        let cli = |args: &[&str]| {
            crate::cli::Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied()))
                .unwrap()
                .command
        };
        let interrupt = cli(&["task", "send", "assistant", "--interrupt", "hi"]);
        assert_eq!(node_scope(interrupt.as_ref()), Some(Scope::NoTarget));
        let plain = cli(&["task", "send", "assistant", "hi"]);
        assert!(matches!(
            node_scope(plain.as_ref()),
            Some(Scope::Verb(Verb::TaskSend, _))
        ));
    }
}
