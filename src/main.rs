mod agent;
mod assistant;
mod cd;
mod cli;

mod commands;
mod completion_candidates;
mod config;
mod context;
mod db;
mod env;
#[cfg(test)]
mod fake_gh;
mod git;
mod github;
mod harness;
mod identity;
mod instructions;
mod issues;
mod link;
mod manager;
mod messages;
mod notify;
mod paths;
mod permissions;
mod placement;
mod pr_history;
mod profiles;
mod projects;
mod remote;
mod render;
mod reports;
mod resolve;
mod review;
mod runtime;
mod search;
mod setup;
mod startup;
mod status;
mod store;
mod tasks;
mod tmux;
mod todo;
mod tui;
mod waiter;
mod wake;
mod warmup;
mod watch;
mod worktrees;

use anyhow::{bail, Result};
use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;

use cli::{
    AgentsCommands, Cli, Commands, DoctorCommands, InboxCommands, ManagerCommands, PrCommands,
    ProjectCommands, ReviewCommands, SetupCommands, TaskCommands, TodoCommands, WarmupCommands,
    WatchCommands, WorktreeArgs, WorktreeCommands,
};

fn main() -> Result<()> {
    CompleteEnv::with_factory(Cli::command).complete();

    let cli = Cli::parse();
    commands::alias::old_name_note();
    let offers_pt = commands::alias::offers_pt(cli.command.as_ref());

    // The wake channel's token leaves the environment before anything runs
    // that could pass it on.
    let wake = match &cli.command {
        Some(Commands::Inbox {
            command: InboxCommands::Watch { harness, .. },
        }) => harness::by_id(harness).and_then(|h| h.wake_env()),
        _ => None,
    };

    // Only once `plete review` has recorded the runner as its task's does the
    // runner go on to find out who it is. One that never gets it, its
    // launcher gone first, ends its job too.
    if let Some(Commands::ReviewJob { review }) = &cli.command {
        if let Err(e) = review::await_go() {
            review::refused(review);
            return Err(e);
        }
    }
    // Who the caller is and what it may do, before the command does
    // anything.
    let authorized = match permissions::authorize(cli.command.as_ref()) {
        Ok(authorized) => authorized,
        Err(e) => {
            if let Some(Commands::ReviewJob { review }) = &cli.command {
                review::refused(review);
            }
            return Err(e);
        }
    };
    let result = run(cli.command, wake);
    if result.is_ok() && offers_pt {
        commands::alias::pt_hint();
    }
    if let Some(action) = authorized {
        action.finish(&result);
    }
    result
}

/// Whether `command` is one a person runs, as against plete's own plumbing
/// (hooks, background jobs, completions): what finishes moving reviews out
/// of the tasks after an upgrade ([`review::migrate_leftovers`]) waits for
/// one. Nor from inside an agent's session.
fn moves_reviews(command: Option<&Commands>) -> bool {
    if crate::env::var(tasks::TASK_ID_ENV).is_ok_and(|v| !v.trim().is_empty()) {
        return false;
    }
    runs_by_a_person(command)
}

fn runs_by_a_person(command: Option<&Commands>) -> bool {
    !matches!(
        command,
        Some(
            Commands::Completions { .. }
                | Commands::Complete { .. }
                | Commands::InitShell
                | Commands::ReviewJob { .. }
                | Commands::Budget { .. }
                | Commands::StoreSync
                | Commands::TaskHook { .. }
                | Commands::TaskStartup { .. }
                | Commands::Inbox { .. }
                | Commands::Manager {
                    command: ManagerCommands::Drain { .. }
                }
        )
    )
}

fn run(command: Option<Commands>, wake: Option<waiter::WakeEnv>) -> Result<()> {
    // Adopting the job files older pletes left destroys nothing, so it runs
    // for a user who works in task shells too; moving reviews does not.
    if runs_by_a_person(command.as_ref()) {
        if let Ok(app) = context::App::open() {
            if moves_reviews(command.as_ref()) {
                review::migrate_leftovers(&app);
            }
            review::adopt_jobs(&app);
        }
    }
    let Some(command) = command else {
        let app = context::App::open()?;
        return commands::tasks::run(&app);
    };

    match command {
        Commands::Completions { shell } => commands::completions::run(shell)?,
        Commands::Complete { what } => commands::completions::run_complete(&what, None)?,
        Commands::InitShell => commands::shell::run_init_shell()?,
        Commands::Notify {
            command,
            title,
            body,
            url,
        } => match command {
            Some(command) => commands::notify::run_command(command)?,
            None => commands::notify::run(title.as_deref(), body.as_deref(), url.as_deref())?,
        },
        Commands::Open { url } => {
            let app = context::App::open()?;
            commands::open::run(&app, &url)?
        }
        Commands::Report { what } => {
            let app = context::App::open()?;
            commands::report::run(&app, what)?
        }
        Commands::Show { reference } => {
            let app = context::App::open()?;
            commands::show::run(&app, &reference)?
        }
        Commands::Search {
            query,
            kinds,
            limit,
            json,
            status,
            reset,
        } => {
            let app = context::App::open()?;
            commands::search::run(&app, &query, &kinds, limit, json, status, reset)?
        }
        Commands::Brief { all } => {
            let app = context::App::open()?;
            assistant::brief::run(&app, all)?
        }
        Commands::InstallShell => commands::install_shell::run()?,
        Commands::Watch { once, due, command } => {
            let app = context::App::open()?;
            match (once, command) {
                (true, _) => watch::run_once(&app, due)?,
                (false, Some(WatchCommands::Install)) => watch::install(&app)?,
                (false, Some(WatchCommands::Uninstall)) => watch::uninstall()?,
                (false, None | Some(WatchCommands::Status)) => watch::status(&app)?,
            }
        }
        Commands::Doctor { command } => {
            let app = context::App::open()?;
            match command {
                Some(DoctorCommands::Wake) => commands::doctor::wake(&app)?,
                None | Some(DoctorCommands::Rename) => commands::doctor::rename(&app)?,
            }
        }
        Commands::Alias { command } => commands::alias::run(command)?,
        Commands::MigrateHome { yes, force } => commands::migrate::run(yes, force)?,
        Commands::Clone { url } => {
            let app = context::App::open()?;
            commands::clone::run(&app, &url)?;
        }
        Commands::Import {
            paths,
            yes,
            remove_originals,
        } => {
            let app = context::App::open()?;
            commands::import::run(&app, &paths, yes, remove_originals)?;
        }
        Commands::Ls { filter } => {
            let app = context::App::open()?;
            commands::ls::run(&app, filter.as_deref())?;
        }
        Commands::Path { filter } => {
            let app = context::App::open()?;
            commands::path::run(&app, &filter)?;
        }
        Commands::Exec { filter } => {
            let app = context::App::open()?;
            commands::exec::run(&app, &filter)?;
        }
        Commands::Tasks => {
            let app = context::App::open()?;
            commands::tasks::run(&app)?;
        }
        Commands::Chat { new, pick } => {
            let app = context::App::open()?;
            commands::chat::run(&app, new, pick)?;
        }
        Commands::Setup { new, command } => {
            let app = context::App::open()?;
            match command {
                None => setup::agent::run(&app, new)?,
                Some(SetupCommands::Apply) => setup::apply::apply(&app)?,
                Some(SetupCommands::Status) => setup::apply::status(&app)?,
                Some(SetupCommands::Discard) => setup::apply::discard(&app)?,
            }
        }
        Commands::Agents { command } => {
            let app = context::App::open()?;
            match command.unwrap_or(AgentsCommands::Ls {
                project: None,
                json: false,
            }) {
                AgentsCommands::Ls { project, json } => {
                    commands::agents::ls(&app, project.as_deref(), json)?
                }
                AgentsCommands::Show { name, project } => {
                    commands::agents::show(&app, &name, project.as_deref())?
                }
                AgentsCommands::New {
                    name,
                    from,
                    project,
                } => commands::agents::new(&app, &name, from.as_deref(), project.as_deref())?,
                AgentsCommands::Edit { name, project } => {
                    commands::agents::edit(&app, &name, project.as_deref())?
                }
            }
        }
        Commands::Warmup { command } => {
            let app = context::App::open()?;
            match command.unwrap_or(WarmupCommands::Ls { json: false }) {
                WarmupCommands::Ls { json } => commands::warmup::ls(&app, json)?,
                WarmupCommands::Show { profile, scope } => {
                    commands::warmup::show(&app, &profile, &scope)?
                }
                WarmupCommands::Refresh { profile, scope } => {
                    commands::warmup::refresh(&app, &profile, scope.as_deref())?
                }
                WarmupCommands::Clear { profile, scope } => {
                    commands::warmup::clear(&app, profile.as_deref(), scope.as_deref())?
                }
                WarmupCommands::Build { profile, scope } => {
                    commands::warmup::build(&app, &profile, &scope)?
                }
            }
        }
        Commands::Todo { command } => {
            let app = context::App::open()?;
            match command.unwrap_or(TodoCommands::Ls { json: false }) {
                TodoCommands::Ls { json } => commands::todo::ls(&app, json)?,
                TodoCommands::Add {
                    text,
                    priority,
                    tasks,
                    json,
                } => commands::todo::add(&app, &text, priority, &tasks, json)?,
                TodoCommands::Done { items, undo, json } => {
                    commands::todo::done(&app, &items, undo, json)?
                }
                TodoCommands::Rm { items, json } => commands::todo::rm(&app, &items, json)?,
            }
        }
        Commands::Explore => {
            let app = context::App::open()?;
            commands::explore::run(&app)?;
        }
        Commands::Prs { repo } => {
            let app = context::App::open()?;
            commands::prs::run(&app, repo.as_deref())?;
        }
        Commands::Review {
            pr,
            repo,
            no_command,
            rerun,
            open,
            command,
        } => {
            let app = context::App::open()?;
            match (command, pr) {
                (Some(ReviewCommands::Open { review, session }), _) => {
                    commands::review::open_named(&app, &review, session.as_deref())?
                }
                (Some(ReviewCommands::Diff { review }), _) => {
                    commands::review::diff(&app, &review)?
                }
                (Some(ReviewCommands::Explore { review }), _) => {
                    commands::review::explore(&app, &review)?
                }
                (None, Some(pr)) => {
                    commands::review::run(&app, &pr, repo.as_deref(), !no_command, rerun, open)?
                }
                (None, None) => bail!("plete review needs a PR or a subcommand"),
            }
        }
        Commands::Pr { command } => {
            let app = context::App::open()?;
            match command {
                PrCommands::Merge {
                    pr,
                    repo,
                    method,
                    keep_branch,
                } => commands::pr::merge(&app, &pr, repo.as_deref(), method, keep_branch)?,
            }
        }
        Commands::ReviewJob { review } => review::run_job(&review)?,
        Commands::Budget { command } => {
            let app = context::App::open()?;
            commands::budget::run(&app, command)?;
        }
        Commands::Sync { repo } => {
            let app = context::App::open()?;
            commands::sync::run(&app, repo.as_deref())?;
        }
        Commands::StoreSync => {
            let app = context::App::open()?;
            store::run_background(&app)?;
        }
        // Run by the agent on every tool call: quick, silent on stdout, and
        // never a failure, whatever goes wrong.
        Commands::TaskHook {
            event,
            harness,
            task,
        } => {
            let _ =
                std::panic::catch_unwind(|| status::run_hook(&harness, &event, task.as_deref()));
        }
        // Started in the background by the agent's session-start hook, whose
        // stdout is the agent's context: says nothing, and never fails.
        Commands::Inbox {
            command: InboxCommands::Watch { task, harness },
        } => {
            let (Some(found), Some(env)) = (harness::by_id(&harness), wake) else {
                return Ok(());
            };
            let watch = std::panic::AssertUnwindSafe(|| waiter::run(found, &task, env));
            if let Ok(Err(e)) = std::panic::catch_unwind(watch) {
                eprintln!("plete inbox watch: {e:#}");
            }
        }
        // Launched in the background with a task's agent; says nothing.
        Commands::TaskStartup { task, session } => {
            let app = context::App::open()?;
            startup::run(&app, &task, session.as_deref())?;
        }
        Commands::Manager { command } => {
            let app = context::App::open()?;
            // `new` says so itself; `drain` is plete's own.
            if matches!(
                command,
                ManagerCommands::Ls { .. } | ManagerCommands::Subtree(_)
            ) {
                eprintln!(
                    "plete: `plete manager …` is deprecated: use `plete task …` (`manager ls` is \
                     `task tree`)"
                );
            }
            match command {
                ManagerCommands::New {
                    name,
                    delegation,
                    brief_file,
                    max_children,
                    project,
                } => commands::manager::new(
                    &app,
                    &commands::manager::NewManager {
                        name: &name,
                        delegation: &delegation,
                        brief_file: brief_file.as_deref(),
                        max_children,
                        project: project.as_deref(),
                    },
                )?,
                ManagerCommands::Ls { json } => commands::manager::ls(&app, json)?,
                ManagerCommands::Subtree(command) => commands::manager::run_tree(&app, command)?,
                ManagerCommands::Drain { after } => {
                    commands::manager::drain(&app, after.as_deref())?
                }
            }
        }
        Commands::Task { command } => {
            let app = context::App::open()?;
            match command {
                TaskCommands::New {
                    name,
                    project,
                    repos,
                    branch,
                    issue,
                    no_issue,
                    prompt,
                    pr,
                    agent,
                    cold,
                    wake,
                    delegation,
                } => commands::task::new(
                    &app,
                    &commands::task::NewTaskArgs {
                        name: &name,
                        project: project.as_deref(),
                        repos: &repos,
                        branch: branch.as_deref(),
                        issue: issue.as_deref(),
                        no_issue,
                        prompt: prompt.as_deref(),
                        pr,
                        agent: agent.as_deref(),
                        cold,
                        wake: wake.as_deref(),
                        delegation: &delegation,
                    },
                )?,
                TaskCommands::Wake { name, interval } => {
                    commands::task::wake(&app, &name, interval.as_deref())?
                }
                TaskCommands::Send {
                    name,
                    message,
                    interrupt,
                } => commands::task::send(&app, &name, &message, interrupt)?,
                TaskCommands::Interrupt { name } => commands::task::interrupt(&app, &name)?,
                TaskCommands::Restart { name, force } => {
                    commands::task::restart(&app, &name, force)?
                }
                TaskCommands::Adopt { name } => commands::task::adopt(&app, &name)?,
                TaskCommands::Ls { archived } => commands::task::ls(&app, archived)?,
                TaskCommands::Quiet { name, off } => commands::task::quiet(&app, &name, !off)?,
                TaskCommands::Notify { name, state } => {
                    commands::task::notify(&app, &name, state == "on")?
                }
                TaskCommands::Open { name } => commands::task::open(&app, &name)?,
                TaskCommands::Archive {
                    name,
                    force,
                    recursive,
                    comment_issue,
                    close_issue,
                } => {
                    let on_issue = match (comment_issue, close_issue) {
                        (_, true) => Some(config::ArchiveIssue::Close),
                        (true, _) => Some(config::ArchiveIssue::Comment),
                        _ => None,
                    };
                    commands::task::archive(&app, &name, force, recursive, on_issue)?
                }
                TaskCommands::Unarchive { name, recursive } => {
                    commands::task::unarchive(&app, &name, recursive)?
                }
                TaskCommands::Delete {
                    name,
                    force,
                    recursive,
                    reparent,
                } => match reparent {
                    true => commands::task::delete_reparenting(&app, &name, force)?,
                    false => commands::task::delete(&app, &name, force, recursive)?,
                },
                TaskCommands::Path { name } => commands::task::path(&app, &name)?,
                TaskCommands::Prs { name, offline } => {
                    commands::task::prs(&app, name.as_deref(), offline)?
                }
                TaskCommands::Last { name, count, json } => {
                    commands::task::last(&app, &name, count.into(), json)?
                }
                TaskCommands::Resync { name, force } => commands::task::resync(&app, &name, force)?,
                TaskCommands::Parent { name, parent } => {
                    commands::task::parent(&app, &name, &parent)?
                }
                TaskCommands::Project {
                    name,
                    project,
                    force,
                } => commands::task::project(&app, &name, &project, force)?,
                TaskCommands::Tree { json } => commands::manager::ls(&app, json)?,
                TaskCommands::Subtree(command) => commands::manager::run_tree(&app, command)?,
            }
        }
        Commands::Projects { command } => {
            let app = context::App::open()?;
            match command {
                None if std::io::IsTerminal::is_terminal(&std::io::stdout()) => {
                    commands::tasks::run_projects(&app)?
                }
                None | Some(ProjectCommands::Ls) => commands::projects::ls(&app)?,
                Some(ProjectCommands::New { name, repos }) => {
                    commands::projects::new(&app, &name, &repos)?
                }
                Some(ProjectCommands::Edit { name }) => commands::projects::edit(&app, &name)?,
                Some(ProjectCommands::Rm { name, force }) => {
                    commands::projects::rm(&app, &name, force)?
                }
            }
        }
        Commands::Worktree(WorktreeArgs { command, task }) => {
            let app = context::App::open()?;
            let task = task.as_deref();
            match command {
                WorktreeCommands::Add { repo, branch, name } => {
                    commands::worktree::add(&app, task, &repo, branch.as_deref(), name.as_deref())?
                }
                WorktreeCommands::Ls => commands::worktree::ls(&app, task)?,
                WorktreeCommands::Rm { name, force } => {
                    commands::worktree::rm(&app, task, &name, force)?
                }
                WorktreeCommands::Path { name } => commands::worktree::path(&app, task, &name)?,
            }
        }
    }
    Ok(())
}
