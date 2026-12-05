use clap::{Args, Parser, Subcommand};
use clap_complete::engine::ArgValueCandidates;

use crate::completion_candidates::{
    all_branch_candidates, capability_candidates, manager_candidates, parent_candidates,
    project_candidates, repo_filter_candidates, review_candidates, task_candidates,
    task_worktree_candidates, warmup_profile_candidates, warmup_scope_candidates,
};
use crate::manager::budget::{BudgetPart, Change};
use crate::permissions::parse_capability;

#[derive(Parser)]
#[command(
    name = "plete",
    bin_name = "plete",
    version,
    about = "Global git repo index and worktree manager"
)]
pub struct Cli {
    /// Omit the subcommand to open the tasks list.
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Clone a repository into the canonical store  
    Clone { url: String },

    /// Bring repositories, branches and worktrees from outside plete into the
    /// store and into tasks (scans `scan_roots` when no path is given)
    Import {
        /// Directories to scan for repositories instead of `scan_roots`
        #[arg(value_hint = clap::ValueHint::DirPath)]
        paths: Vec<String>,
        /// Import everything found, one task per branch, without asking
        #[arg(short, long)]
        yes: bool,
        /// Remove each original worktree or branch once its task has a copy
        #[arg(long)]
        remove_originals: bool,
    },

    /// List the repositories in the store
    Ls {
        #[arg(add = ArgValueCandidates::new(repo_filter_candidates))]
        filter: Option<String>,
    },

    /// Open the file explorer for the repository or task you are in
    Explore,

    /// List a repository's open pull requests
    Prs {
        /// Repository to list; defaults to the one containing the current directory
        #[arg(add = ArgValueCandidates::new(repo_filter_candidates))]
        repo: Option<String>,
    },

    /// Check a pull request out into its review and have the review's agent
    /// review it, opening nothing (a review is one per pull request, with a
    /// worktree and a session of its own). Prints the review's worktree path,
    /// and on stderr the commands to go to it: `plete review explore|diff|open
    /// <review>`; `--open` goes there now. Archive and delete a review with
    /// `plete task archive|delete <review>`
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Review {
        /// PR number, with or without a leading #, or the PR's URL
        #[arg(required = true)]
        pr: Option<String>,
        /// Repository the PR belongs to; defaults to the one containing the current directory
        #[arg(long, add = ArgValueCandidates::new(repo_filter_candidates))]
        repo: Option<String>,
        /// Only check the PR out: do not ask the review's agent to review it
        #[arg(long, visible_alias = "no-agent")]
        no_command: bool,
        /// Ask for the review again even if this commit was reviewed already
        #[arg(long, conflicts_with = "no_command")]
        rerun: bool,
        /// Go to the review now: its diff viewer, then a shell in its worktree
        /// (the path and a `cd`, when not interactive)
        #[arg(long)]
        open: bool,
        #[command(subcommand)]
        command: Option<ReviewCommands>,
    },

    /// Pull requests: merge one
    Pr {
        #[command(subcommand)]
        command: PrCommands,
    },

    /// Run the background job recorded on a review (started by `plete review`)
    #[command(hide = true)]
    ReviewJob { review: String },

    /// What plete runs for budgets (run by plete)
    #[command(hide = true)]
    Budget {
        #[command(subcommand)]
        command: BudgetCommands,
    },

    /// Fetch every repository in the store, fast-forwarding clean trunks
    Sync {
        /// Sync only this repository
        #[arg(long, add = ArgValueCandidates::new(repo_filter_candidates))]
        repo: Option<String>,
    },

    /// Run a background store sync (started by commands that touch the network)
    #[command(hide = true)]
    StoreSync,

    /// The tasks list: open, explore, archive and delete tasks (also plain `plete`)
    Tasks,

    /// Talk to the assistant: resume its most recently active session in
    /// tmux, start a new one, or pick one
    Chat {
        /// Start a new session, called NAME if given
        #[arg(long, value_name = "NAME", num_args = 0..=1, conflicts_with = "pick")]
        new: Option<Option<String>>,
        /// Choose a session: resume, start, rename or end one, or mark the
        /// primary one (without a terminal, list them)
        #[arg(long)]
        pick: bool,
    },

    /// Set plete up in a chat with the setup agent, which stages changes
    /// for you to apply (with a subcommand: apply, list or drop them)
    #[command(args_conflicts_with_subcommands = true)]
    Setup {
        /// Start a fresh setup session instead of resuming the last one
        #[arg(long)]
        new: bool,
        #[command(subcommand)]
        command: Option<SetupCommands>,
    },

    /// The assistant's todo list, `todo.md` in its home (with no
    /// subcommand: the list)
    Todo {
        #[command(subcommand)]
        command: Option<TodoCommands>,
    },

    /// Check that plete's own machinery works
    Doctor {
        /// Without one: what is left over from jeet's old name
        #[command(subcommand)]
        command: Option<DoctorCommands>,
    },

    /// Tasks: a workspace directory with any number of worktrees in it
    Task {
        #[command(subcommand)]
        command: TaskCommands,
    },

    /// Managers: tasks under the assistant that delegate to tasks under them
    Manager {
        #[command(subcommand)]
        command: ManagerCommands,
    },

    /// Projects: repositories, AGENTS.md and skills a task can start from
    /// (with no subcommand: the projects tab on a terminal, else the list)
    Projects {
        #[command(subcommand)]
        command: Option<ProjectCommands>,
    },

    /// Agent profiles: what a task's agent is started as (`task new --agent
    /// <name>`), kept in $PLETE_HOME/agents/ and in projects (with no
    /// subcommand: the list)
    Agents {
        #[command(subcommand)]
        command: Option<AgentsCommands>,
    },

    /// Session warm-ups of agent profiles with `[warmup]`: what each
    /// explored, whether it is fresh, and rebuilding or deleting it (with no
    /// subcommand: the list)
    Warmup {
        #[command(subcommand)]
        command: Option<WarmupCommands>,
    },

    /// Record an agent's hook event for a task's status (run by the agent)
    #[command(hide = true)]
    TaskHook {
        /// The hook event, e.g. Stop; the hook's payload arrives on stdin
        #[arg(default_value = "")]
        event: String,
        /// The harness whose hook it is
        #[arg(long, default_value = "claude-code")]
        harness: String,
        /// The task plete launched the agent for
        #[arg(long)]
        task: Option<String>,
    },

    /// Hand a task's agent its messages as they come (run by the agent)
    #[command(hide = true)]
    Inbox {
        #[command(subcommand)]
        command: InboxCommands,
    },

    /// Watch a task's agent start, for a trust prompt (run by plete)
    #[command(hide = true)]
    TaskStartup {
        /// The task's id
        task: String,
        /// The session plete started it with
        #[arg(long)]
        session: Option<String>,
    },

    /// Worktrees of the current task (from $PLETE_TASK_ID or the current directory)
    Worktree(WorktreeArgs),

    /// Print the path to a repository's trunk in the store
    Path {
        #[arg(add = ArgValueCandidates::new(repo_filter_candidates))]
        filter: String,
    },

    /// Start an interactive shell in a repository's trunk
    Exec {
        /// Repository: a name like `api`, `owner/repo`, or an id
        #[arg(add = ArgValueCandidates::new(repo_filter_candidates))]
        filter: String,
    },

    /// Poll GitHub — notifications, your pull requests' checks, the projects
    /// in `[watch]` — and send what is new where `[[assistant.rules]]` say
    /// (with neither --once nor a subcommand: its status)
    #[command(args_conflicts_with_subcommands = true)]
    Watch {
        /// Poll once and exit: what launchd and the tasks list run
        #[arg(long)]
        once: bool,
        /// With --once, ask each source only when its interval has passed
        /// (`[watch]`'s `notifications_interval_secs` and `interval_secs`):
        /// what the timer and the tasks list run
        #[arg(long, requires = "once")]
        due: bool,
        #[command(subcommand)]
        command: Option<WatchCommands>,
    },

    /// Notify the user, through the backends `[notify] via` names (by
    /// default, Notification Center on macOS); or run the sender that sends
    /// what is queued
    #[command(args_conflicts_with_subcommands = true)]
    Notify {
        #[command(subcommand)]
        command: Option<NotifyCommands>,
        /// The notification's title
        title: Option<String>,
        /// The notification's text
        #[arg(long)]
        body: Option<String>,
        /// Web page opened when the notification is clicked, where the
        /// notifier can (terminal-notifier on macOS)
        #[arg(long)]
        url: Option<String>,
    },

    /// Open a plete:// link: switch to the plete screen that is open, or start one
    Open {
        /// A link: plete://task/<slug>, plete://review/<slug> or plete://report/<id>
        url: String,
    },

    /// Tell this task's parent how it is going (progress, done, blocked,
    /// question), or answer, pass on and list the questions that reach you
    Report {
        #[command(subcommand)]
        what: ReportCommands,
    },

    /// Print the whole text of a report (r123) or a message (m45) that plete
    /// gave you as a line or in a digest
    Show {
        /// The reference: r and a report's number, or m and a message's
        #[arg(value_name = "REF")]
        reference: String,
    },

    /// Find the notes, briefs, reports, plans and READMEs that answer a
    /// question or request in plain language
    Search {
        /// What you want to know or find, in your own words
        #[arg(required_unless_present_any = ["status", "reset"])]
        query: Vec<String>,
        /// Only search these kinds of documents: assistant, tasks, projects,
        /// repos (repeatable)
        #[arg(long = "in", value_name = "KIND", value_enum)]
        kinds: Vec<SearchKind>,
        /// How many documents to show (at most 20)
        #[arg(short = 'n', long, default_value_t = 5)]
        limit: usize,
        /// Print JSON
        #[arg(long)]
        json: bool,
        /// Show what is indexed for you instead
        #[arg(long, conflicts_with = "reset")]
        status: bool,
        /// Empty the search index; it is rebuilt on the next search (user
        /// and assistant only)
        #[arg(long)]
        reset: bool,
    },

    /// Print what was kept for the assistant since you last ran this
    /// (reports, messages, watch events), then the open asks you hold
    Brief {
        /// Everything kept (the last 30 days), leaving what you have read
        /// as it is
        #[arg(long)]
        all: bool,
    },

    /// Print shell integration snippet for native cd command
    InitShell,

    /// Configure shell integration in ~/.zshrc or ~/.bashrc
    InstallShell,

    /// The short name `pt`: a link to plete, made only when you ask
    Alias {
        #[command(subcommand)]
        command: AliasCommands,
    },

    /// Move the data home from ~/.jeet to ~/.plete
    MigrateHome {
        /// Go ahead (without it, the plan is printed and nothing moves)
        #[arg(long)]
        yes: bool,
        /// Go ahead although agent sessions are running
        #[arg(long)]
        force: bool,
    },

    /// Generate completion scripts for different shells  
    Completions {
        #[arg(value_enum)]
        shell: crate::commands::completions::CompletionShell,
    },

    /// Query & list completion candidates (repos, branches)
    Complete { what: String },
}

/// A kind of document `plete search --in` narrows to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SearchKind {
    Assistant,
    Tasks,
    Projects,
    Repos,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ReportCommands {
    /// A milestone worth knowing about
    Progress {
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// Push it to the assistant now, if this task holds
        /// `assistant.interrupt` and reports to the assistant: posted at
        /// once at an idle prompt, at the end of a running turn. For what
        /// cannot wait, never progress. Without it, it is kept for the
        /// assistant as ever, and this fails
        #[arg(long)]
        interrupt: bool,
    },
    /// The work is finished: say where it is
    Done {
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// Push it to the assistant now, if this task holds
        /// `assistant.interrupt` and reports to the assistant: posted at
        /// once at an idle prompt, at the end of a running turn. For what
        /// cannot wait, never progress. Without it, it is kept for the
        /// assistant as ever, and this fails
        #[arg(long)]
        interrupt: bool,
    },
    /// Stuck: say on what
    Blocked {
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// Push it to the assistant now, if this task holds
        /// `assistant.interrupt` and reports to the assistant: posted at
        /// once at an idle prompt, at the end of a running turn. For what
        /// cannot wait, never progress. Without it, it is kept for the
        /// assistant as ever, and this fails
        #[arg(long)]
        interrupt: bool,
    },
    /// A decision this task needs from above
    Question {
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// The question is a request for sign-off: it is marked so, and
        /// notifies as 🙋 "needs your sign-off"
        #[arg(long)]
        signoff: bool,
        /// Push it to the assistant now, if this task holds
        /// `assistant.interrupt` and reports to the assistant: posted at
        /// once at an idle prompt, at the end of a running turn. For what
        /// cannot wait, never progress. Without it, it is kept for the
        /// assistant as ever, and this fails
        #[arg(long)]
        interrupt: bool,
    },
    /// Answer an open question you hold (any in the tree, at your own
    /// terminal); the task that asked gets it, each manager in between a copy
    Answer {
        /// The question's report id, as `plete report ls` shows it
        id: i64,
        #[arg(allow_hyphen_values = true)]
        message: String,
    },
    /// Pass an open question you hold to your parent; from the assistant,
    /// to the user
    Escalate {
        /// The question's report id
        id: i64,
    },
    /// The open questions you hold (every one in the tree, for the user)
    Ls,
}

#[derive(Subcommand)]
pub enum InboxCommands {
    /// Hand the agent of the session whose start hook runs this what is
    /// queued for it, through its wake channel, until the session ends
    Watch {
        /// The task plete launched the agent for
        #[arg(long)]
        task: String,
        /// The harness whose hook runs it
        #[arg(long, default_value = "claude-code")]
        harness: String,
    },
}

#[derive(Subcommand)]
pub enum TaskCommands {
    /// Start a task and print its directory; with no --repo it is an empty canvas
    New {
        name: String,
        /// Project to start from: copies its AGENTS.md and skills, and adds a
        /// worktree of each of its repositories (a --repo for one
        /// of them, with no --branch, adds nothing twice); under a manager
        /// with a project, that one when this is not given
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
        /// Repository to add a worktree of straight away (repeatable)
        #[arg(long = "repo", value_name = "REPO", add = ArgValueCandidates::new(repo_filter_candidates))]
        repos: Vec<String>,
        /// Branch for the worktree of the single --repo
        #[arg(long, requires = "repos")]
        branch: Option<String>,
        /// Link the task to a GitHub issue: `--issue 12` (in the first
        /// --repo), `o/r#12` or its URL links one that exists, writing nothing
        /// to GitHub; a bare `--issue` (after the name) makes one in the first
        /// --repo, assigned to you (plete never makes or applies labels), and needs the
        /// `issue.create` capability. The issue's title, body and labels go
        /// into the brief as untrusted data, the branch defaults to
        /// `<number>-<name>`, and the agent is told to put `Closes o/r#12` in
        /// its PR. One live task holds an issue
        #[arg(long, value_name = "ISSUE", num_args = 0..=1, default_missing_value = "")]
        issue: Option<String>,
        /// Under a task linked to an issue, make no sub-issue for this one
        /// (by default one is made and attached when the task has a --repo,
        /// you hold `issue.create`, the repository is writable and under the
        /// same owner)
        #[arg(long, conflicts_with = "issue")]
        no_issue: bool,
        /// Start the task's agent straight away, with this as its first prompt
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
        /// The task's PR policy, over its project's and the global
        /// `[tasks] pr`: auto (a ready PR), draft, or ask first
        #[arg(long, value_enum)]
        pr: Option<crate::config::PrMode>,
        /// The agent profile to start it as (`plete agents ls`): its
        /// instructions follow the brief, and its settings are the task's
        /// defaults
        #[arg(long, value_name = "PROFILE")]
        agent: Option<String>,
        /// Start the agent cold: skip the profile's `[warmup]` for this task
        #[arg(long, requires = "agent")]
        cold: bool,
        /// Wake its agent when it sits idle this long, as `15m` (s, m, h or
        /// d; `off` for none), over the profile's `wake`; `plete watch`
        /// sends the wake-ups
        #[arg(long, value_name = "INTERVAL")]
        wake: Option<String>,
        #[command(flatten)]
        delegation: Box<Delegation>,
    },

    /// Show, set or clear how often a task's idle agent is woken, as `15m`
    /// (s, m, h or d) or `off`; `plete watch` sends the wake-ups
    Wake {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// The interval, or `off`; none shows the current one
        interval: Option<String>,
    },

    /// Keep a task's done and questions from notifying the user (what is
    /// escalated or stuck still does); only the user or the assistant
    Quiet {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Let them notify again
        #[arg(long)]
        off: bool,
    },

    /// Set whether a task's done and questions notify the user (`on`, or
    /// `off`: what is escalated or stuck still does); only the user or the
    /// assistant
    Notify {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },

    /// List tasks, most recently active first
    Ls {
        /// List archived tasks instead of active ones
        #[arg(long)]
        archived: bool,
    },

    /// Attach to the task's agent in tmux, starting it if needed (prints the
    /// task directory instead of attaching when not interactive); a review's
    /// name works too
    Open {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
    },

    /// Send the task's agent a message: typed in when it is idle, queued
    /// for when it stops or sits idle when it is busy or waiting on you, its
    /// first prompt when it is not running (`assistant` for the assistant; a
    /// review's name reaches its agent, for you and the task that asked for it)
    Send {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// To `assistant` only: push it to the assistant now, if the sender
        /// holds `assistant.interrupt` (a task under the assistant), or is
        /// not gated. Posted at once at an idle prompt, at the end of a
        /// running turn. Without it, it is kept for the assistant, and this
        /// fails
        #[arg(long)]
        interrupt: bool,
    },

    /// End the task agent's current turn, keeping its session: only while
    /// it is working or waiting on you, and not over text you have not sent
    Interrupt {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
    },

    /// End the task's agent and resume its session in a new one, so
    /// it runs on this plete and keeps its conversation (`assistant`: each of
    /// the assistant's windows). Whatever it left running in the background
    /// (subagents, workflows, /loop schedules) ends with it (a review's name
    /// works too)
    Restart {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Restart even while it is mid-turn, waiting on you, starting, or
        /// has text in its prompt that was not sent
        #[arg(short, long)]
        force: bool,
    },

    /// Vouch for an agent an older plete started, which plete has no record
    /// of, so its plete commands work without restarting it (`assistant`:
    /// the assistant's windows). Run it yourself, from a terminal outside
    /// plete's tmux sessions
    Adopt {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
    },

    /// Remove a task's worktrees to free the disk, keeping what restores them
    /// (a review's name works too)
    Archive {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Do not ask, even when files git ignores (which are not kept) would go
        #[arg(short, long)]
        force: bool,
        /// Archive every active task under it too, leaves first, asking once
        #[arg(short, long)]
        recursive: bool,
        /// Say on the issue a done task is linked to that it is done (needs
        /// `issue.create`, a writable repo and an open issue; a task is done
        /// when a PR of it merged or its last report is `done`). Over `[tasks]
        /// on_archive_issue`; applies to each task with --recursive
        #[arg(long, conflicts_with = "close_issue")]
        comment_issue: bool,
        /// As --comment-issue, and close the issue as completed
        #[arg(long)]
        close_issue: bool,
    },

    /// Bring an archived task's worktrees back (a review's name works too)
    Unarchive {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Bring every archived task under it back too, top-down
        #[arg(short, long)]
        recursive: bool,
    },

    /// Delete a task and everything it owns (a review's name works too)
    Delete {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Do not ask, even when work would be lost
        #[arg(short, long)]
        force: bool,
        /// Delete every task under it too, leaves first, asking once
        #[arg(short, long)]
        recursive: bool,
        /// Move the tasks under it to its parent, then delete it alone
        #[arg(long, conflicts_with = "recursive")]
        reparent: bool,
    },

    /// Print a task's directory (a review's name works too)
    Path {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
    },

    /// Look up the task's pull requests on GitHub and list its PR history
    Prs {
        /// Task to list; defaults to $PLETE_TASK_ID, then the task you are in
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: Option<String>,
        /// List what is recorded, without asking GitHub
        #[arg(long)]
        offline: bool,
    },

    /// Show what the task's agent last said and how its last turn ended
    Last {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Show its last N messages, oldest first
        #[arg(short = 'n', long = "messages", value_name = "N", default_value_t = 1,
              value_parser = clap::value_parser!(u16).range(1..))]
        count: u16,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },

    /// Copy the task's project files (AGENTS.md, skills) in again
    Resync {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// Replace copies the task has changed, too
        #[arg(short, long)]
        force: bool,
    },

    /// Move the task, with the tasks under it, under another parent; `none` is the assistant
    ///
    /// A task started by the user with no parent stays top-level: it is not moved.
    Parent {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// The new parent's exact name, or `none` for directly under the assistant (a task
        /// named `none` cannot be named)
        parent: String,
    },

    /// Move the task to another project, or `none` to take it out of its project
    Project {
        #[arg(add = ArgValueCandidates::new(task_candidates))]
        name: String,
        /// The project's name, or `none` (a project named `none` cannot be named)
        project: String,
        /// Replace and delete copies the task has changed, too
        #[arg(short, long)]
        force: bool,
    },

    /// The tree under the assistant
    Tree {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },

    #[command(flatten)]
    Subtree(TreeCommands),
}

/// Where a new task sits in the tree, and what it is asked and allowed.
#[derive(Args, Clone, Default)]
pub struct Delegation {
    /// The task it reports to: `assistant`, or a task under it by its exact
    /// name. Made by the assistant, a task reports to it without this; made
    /// by a task under it, to that task; a manager the user makes, to the
    /// assistant
    #[arg(long, add = ArgValueCandidates::new(parent_candidates))]
    pub parent: Option<String>,
    /// What its parent wants of it, shown to its agent as each session
    /// starts (needs a parent)
    #[arg(long, allow_hyphen_values = true)]
    pub goal: Option<String>,
    /// When it is done, alongside --goal
    #[arg(long = "done", allow_hyphen_values = true)]
    pub done_when: Option<String>,
    /// What it may do (comma-separated capabilities), within what its
    /// parent holds; default `[tasks] default_allow`, or `[managers]
    /// manager_default` for a manager, else every capability
    #[arg(long, value_delimiter = ',', value_parser = parse_capability, add = ArgValueCandidates::new(capability_candidates))]
    pub allow: Option<Vec<String>>,
    /// What it may spend: hours (4h), minutes (30m) and turns (20turns),
    /// comma-separated, within what is left above it
    #[arg(long, value_delimiter = ',', value_parser = crate::manager::budget::parse_part)]
    pub budget: Vec<BudgetPart>,
    /// How its budget is enforced, and below it unless a task there says
    /// otherwise: on, off or auto (default: its parent's, else `[budget]
    /// mode`)
    #[arg(long, value_name = "MODE", value_parser = ["on", "off", "auto"])]
    pub budget_mode: Option<String>,
    /// Started on the user's word: its done and questions notify the user
    /// at any depth (`[notify] events`). For the assistant; what the user
    /// makes at their own terminal is theirs already
    #[arg(long)]
    pub for_user: bool,
    /// Its done and questions notify the user (for a task the user started
    /// this is the default; `--for-user` implies it). Only the user or the
    /// assistant sets it
    #[arg(long, conflicts_with = "quiet")]
    pub notify: bool,
    /// Its done and questions do not notify the user; what is escalated or
    /// stuck still does: the same as `plete task notify <task> off`. Only
    /// the user or the assistant sets it
    #[arg(long)]
    pub quiet: bool,
    /// Give it `[tasks] default_budget`, cut to what is left, when no
    /// `--budget` names one: what a manager gets, and a profile asks for with
    /// `budget = "default"`.
    #[arg(skip)]
    pub default_budget: bool,
    /// Unasked, grant it `[managers] manager_default` rather than `[tasks]
    /// default_allow`: what `plete manager new` made, and makes.
    #[arg(skip)]
    pub manager_grant: bool,
}

#[derive(Subcommand)]
pub enum BudgetCommands {
    /// Ask the classifier what to do with a task that crossed a threshold,
    /// and print its answer; applies nothing unless --apply
    Classify {
        task: String,
        /// The threshold crossed, in per cent
        #[arg(long, value_parser = ["80", "100"])]
        level: String,
        /// Do what it answers (what a crossing under `auto` runs, detached)
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand)]
pub enum ManagerCommands {
    /// Make a manager and start its agent: under the assistant, or under
    /// --parent; it reads its brief and delegates to tasks below it
    New {
        name: String,
        #[command(flatten)]
        delegation: Delegation,
        /// A longer brief, read from this file: it follows --goal in the
        /// manager's brief (or, with no --goal, is its goal); the two
        /// together at most 8000 bytes
        #[arg(long, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        brief_file: Option<std::path::PathBuf>,
        /// How many active tasks it may have under it at once; at most
        /// `[tasks] max_children`, its default
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        max_children: Option<u32>,
        /// Project to start from: its skills and AGENTS.md (as PROJECT.md,
        /// beside the manager's own instructions) are copied in, and tasks
        /// made under the manager default to it. No worktrees are added
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
    },

    /// The tree under the assistant
    Ls {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },

    /// The tree verbs, as on `plete task`.
    #[command(flatten)]
    Subtree(TreeCommands),

    /// Start what waits on `[tasks] max_live`, while there is room (run
    /// by plete when a task's session ends)
    #[command(hide = true)]
    Drain {
        /// The task whose session is ending: wait a few seconds for it to
        /// go first, as its own slot is the one to fill
        #[arg(long, value_name = "TASK_ID")]
        after: Option<String>,
    },
}

/// Looking at and steering a task under the assistant and what is below
/// it: `plete task show|grant|budget|pause|resume|stop`, and the same under
/// `plete manager`.
#[derive(Subcommand)]
pub enum TreeCommands {
    /// A task under the assistant: its brief, grant, budget and children
    Show {
        #[arg(add = ArgValueCandidates::new(manager_candidates))]
        name: String,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },

    /// Replace what a task under the assistant may do (comma-separated
    /// capabilities)
    Grant {
        #[arg(add = ArgValueCandidates::new(manager_candidates))]
        name: String,
        #[arg(value_delimiter = ',', required_unless_present = "none", value_parser = parse_capability, add = ArgValueCandidates::new(capability_candidates))]
        caps: Vec<String>,
        /// Grant nothing
        #[arg(long, conflicts_with = "caps")]
        none: bool,
    },

    /// Change what a task under the assistant may spend: `+` raises it
    /// (+1h, +20turns), `=` sets it (=2h,40turns), within what is left
    /// above it; `--mode` sets how it is enforced
    Budget {
        #[arg(add = ArgValueCandidates::new(manager_candidates))]
        name: String,
        #[arg(value_parser = crate::manager::budget::parse_change)]
        change: Option<Change>,
        /// on, off or auto for it and the tasks below it; `inherit` clears
        /// its own
        #[arg(long, value_parser = ["on", "off", "auto", "inherit"])]
        mode: Option<String>,
    },

    /// Pause a task under the assistant and everything below it: each
    /// agent's turn is interrupted, and nothing more is handed to them
    Pause {
        #[arg(add = ArgValueCandidates::new(manager_candidates))]
        name: String,
    },

    /// Let a paused or stopped task run again, and hand over what waited
    Resume {
        #[arg(add = ArgValueCandidates::new(manager_candidates))]
        name: String,
    },

    /// Stop a task under the assistant and everything below it: their
    /// agents end, and none starts again until it is resumed
    Stop {
        #[arg(add = ArgValueCandidates::new(manager_candidates), required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        /// Every task under the assistant (only the user)
        #[arg(long)]
        all: bool,
    },
}

/// `plete warmup`.
#[derive(Subcommand)]
pub enum WarmupCommands {
    /// The warm-ups kept: profile, scope, when built, commit, size, status,
    /// and the turns and time the build took
    #[command(
        long_about = "The warm-ups kept: profile, scope (a repo's store id, or a project), \
when built, commit, size (the base's input tokens), status (fresh, stale with the \
trigger that fired, or building) and the turns and time the build took. Status is \
by the default branch as last fetched.\n\n\
A fork resends the whole base on every turn. Prompt caching helps only within its \
TTL and only when prefixes match (each task's system prompt and hooks differ from the \
base's), so the saving is mostly time, not tokens: a task pays base-size input on every \
turn instead of a one-time exploration. The warm-up is not a task: it takes no \
`max_live` slot and is charged to no task's or parent's budget; its own `max_turns` and \
`timeout` bound it."
    )]
    Ls {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },

    /// Print what a warm-up found: its CONTEXT.md
    Show {
        #[arg(add = ArgValueCandidates::new(warmup_profile_candidates))]
        profile: String,
        #[arg(add = ArgValueCandidates::new(warmup_scope_candidates))]
        scope: String,
    },

    /// Rebuild warm-ups now, spending a headless session each (all scopes of
    /// the profile if none is named; a scope not built yet is a repo's store id
    /// or a project's name)
    Refresh {
        #[arg(add = ArgValueCandidates::new(warmup_profile_candidates))]
        profile: String,
        #[arg(add = ArgValueCandidates::new(warmup_scope_candidates))]
        scope: Option<String>,
    },

    /// Delete warm-ups (every one, a profile's, or one scope's); the next
    /// task rebuilds
    Clear {
        #[arg(add = ArgValueCandidates::new(warmup_profile_candidates))]
        profile: Option<String>,
        #[arg(add = ArgValueCandidates::new(warmup_scope_candidates))]
        scope: Option<String>,
    },

    /// Build one warm-up, then start the tasks held for it: what `task new`
    /// launches, detached
    #[command(hide = true)]
    Build { profile: String, scope: String },
}

/// `plete agents`.
#[derive(Subcommand)]
pub enum AgentsCommands {
    /// The profiles a task may be started as, and where each is from
    Ls {
        /// As a task in this project sees them: its own come first
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a profile: where it is from, then its file
    Show {
        name: String,
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
    },
    /// Write a new profile and print its path: a starter, or a copy of
    /// --from (a built-in's name makes a copy of your own to edit)
    New {
        name: String,
        /// The profile to copy
        #[arg(long)]
        from: Option<String>,
        /// Make it the project's, for its tasks only
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
    },
    /// Open a profile's file in your editor
    Edit {
        name: String,
        #[arg(long, add = ArgValueCandidates::new(project_candidates))]
        project: Option<String>,
    },
}

/// What `plete review` reaches in a review that exists.
#[derive(Subcommand)]
pub enum ReviewCommands {
    /// Attach to the review's agent in tmux, starting it if needed: what
    /// `plete task open <review>` does
    Open {
        #[arg(add = ArgValueCandidates::new(review_candidates))]
        review: String,
        /// Resume this agent session instead of the review's latest one
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },

    /// Show the PR's diff in the review viewer, on the review's worktree
    Diff {
        #[arg(add = ArgValueCandidates::new(review_candidates))]
        review: String,
    },

    /// Open the file explorer in the review's worktree
    Explore {
        #[arg(add = ArgValueCandidates::new(review_candidates))]
        review: String,
    },
}

#[derive(Subcommand)]
pub enum PrCommands {
    /// Merge a pull request, only when it is open, not a draft, free of
    /// conflicts, its checks have all passed and GitHub does not block it
    Merge {
        /// PR number, with or without a leading #, or the PR's URL
        pr: String,
        /// Repository the PR belongs to; defaults to the PR URL's, then the
        /// one containing the current directory
        #[arg(long, add = ArgValueCandidates::new(repo_filter_candidates))]
        repo: Option<String>,
        /// Merge method (default: `[merge] method` in config.toml if the
        /// repository allows it, else the repository's default)
        #[arg(long, value_enum)]
        method: Option<crate::github::MergeMethod>,
        /// Keep the PR's branch on GitHub instead of deleting it
        #[arg(long)]
        keep_branch: bool,
    },
}

#[derive(Subcommand)]
pub enum AliasCommands {
    /// Link `pt` to plete in ~/.local/bin or ~/bin, whichever is on PATH
    /// (never over another pt)
    Install {
        /// Put the link in this directory instead
        #[arg(long, value_hint = clap::ValueHint::DirPath)]
        dir: Option<std::path::PathBuf>,
    },
    /// Say whether pt is plete's, shadowed, or someone else's
    Status,
    /// Remove the pt link, if it is plete's
    Uninstall,
}

#[derive(Subcommand)]
pub enum DoctorCommands {
    /// List what is left from before the rename from jeet: its launchd jobs,
    /// tmux sessions, task markers, the shell line, the data home and the
    /// pt alias (read-only)
    Rename,
    /// Show each live session's wake channel: watched, backing off after a
    /// refused post, due a repair, or off, and when it was last resumed to
    /// get a new watcher (read-only)
    Wake,
}

#[derive(Subcommand)]
pub enum TodoCommands {
    /// List the items, numbered, most important first
    Ls {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },

    /// Add an item, in priority order
    Add {
        /// What there is to do
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// Its priority: 1 is the most important (written as `!p1`)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(1..=9))]
        priority: Option<u8>,
        /// A task it is about (written as `@slug`; repeatable)
        #[arg(long = "task", value_name = "TASK", add = ArgValueCandidates::new(task_candidates))]
        tasks: Vec<String>,
        /// Print the item as JSON
        #[arg(long)]
        json: bool,
    },

    /// Tick items off, by text or number
    Done {
        /// The item's text, or enough of it to tell it apart; or its number
        /// in `plete todo ls`, which moves as items are added and removed
        #[arg(required = true, value_name = "ITEM")]
        items: Vec<String>,
        /// Put them back as not done
        #[arg(long)]
        undo: bool,
        /// Print the items as JSON
        #[arg(long)]
        json: bool,
    },

    /// Remove items, by text or number
    #[command(alias = "remove")]
    Rm {
        /// The item's text, or enough of it to tell it apart; or its number
        /// in `plete todo ls`, which moves as items are added and removed
        #[arg(required = true, value_name = "ITEM")]
        items: Vec<String>,
        /// Print the removed items as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum SetupCommands {
    /// Review each staged change as a diff and apply it with a yes, after a
    /// backup (only at your own terminal)
    Apply,

    /// List the staged changes, their targets' hashes and the last applied run
    Status,

    /// Drop every staged change
    Discard,
}

#[derive(Subcommand)]
pub enum WatchCommands {
    /// Poll in the background, every `[watch]` tick (the smaller of `interval_secs` and `notifications_interval_secs`): a launchd job
    /// on macOS; elsewhere, print a systemd user timer to set up
    Install,

    /// Stop polling in the background
    Uninstall,

    /// Say whether the watcher is installed, when it last polled and what
    /// it follows
    Status,
}

#[derive(Subcommand)]
pub enum NotifyCommands {
    /// Send what is queued for the user as it comes, until killed: what
    /// `plete notify install` keeps running
    Serve,

    /// Keep the sender running in the background: a launchd agent on
    /// macOS, a systemd user unit elsewhere
    Install,

    /// Stop running the sender in the background
    Uninstall,

    /// Register plete as the handler of plete:// links, so a notification, a
    /// browser or Slack can open a task, review or report (asks for nothing
    /// else; refused from an agent's pane)
    InstallLink,

    /// Remove the plete:// link handler
    UninstallLink,

    /// Set a backend up at your own terminal: for slack, store the bot
    /// token in the OS keyring (read without echo) and set `[notify.slack]
    /// user`; for ntfy, set `[notify.ntfy]` and store any access token
    /// (refused from an agent's pane)
    Setup {
        #[command(subcommand)]
        backend: NotifySetup,
    },

    /// Queue a test notification and say whether the sender sent it
    Test,

    /// Print the Slack app manifest for `plete notify setup slack`
    SlackManifest,
}

#[derive(Subcommand)]
pub enum NotifySetup {
    /// A Slack app's bot: notifications as direct messages to you
    Slack,
    /// An ntfy topic: notifications on your phone or desktop
    Ntfy,
}

#[derive(Subcommand)]
pub enum ProjectCommands {
    /// List projects
    Ls,

    /// Make a project and print its directory
    New {
        name: String,
        /// Repository every task from it starts with a worktree of (repeatable)
        #[arg(long = "repo", value_name = "REPO", add = ArgValueCandidates::new(repo_filter_candidates))]
        repos: Vec<String>,
    },

    /// Edit a project's project.toml in your editor
    Edit {
        #[arg(add = ArgValueCandidates::new(project_candidates))]
        name: String,
    },

    /// Delete a project; tasks made from it keep their copies of its files
    #[command(alias = "remove")]
    Rm {
        #[arg(add = ArgValueCandidates::new(project_candidates))]
        name: String,
        /// Do not ask
        #[arg(short, long)]
        force: bool,
    },
}

/// `plete worktree <op>`, scoped to one task.
#[derive(Args)]
pub struct WorktreeArgs {
    #[command(subcommand)]
    pub command: WorktreeCommands,

    /// Task to act on; defaults to $PLETE_TASK_ID, then the task you are in
    #[arg(long, global = true, add = ArgValueCandidates::new(task_candidates))]
    pub task: Option<String>,
}

#[derive(Subcommand)]
pub enum WorktreeCommands {
    /// Add a worktree of a repository to the task and print its path
    Add {
        /// Repository: a name like `api`, `owner/repo`, an id, or a clone URL
        #[arg(add = ArgValueCandidates::new(repo_filter_candidates))]
        repo: String,
        /// Check this branch out (created from the default branch if it is new)
        #[arg(short, long, add = ArgValueCandidates::new(all_branch_candidates))]
        branch: Option<String>,
        /// Directory name inside the task (default: the repository name)
        #[arg(long)]
        name: Option<String>,
    },

    /// List the task's worktrees
    Ls,

    /// Remove a worktree from the task
    #[command(alias = "remove")]
    Rm {
        #[arg(add = ArgValueCandidates::new(task_worktree_candidates))]
        name: String,
        /// Remove it even if it holds uncommitted or unpushed work
        #[arg(short, long)]
        force: bool,
    },

    /// Print a worktree's path
    Path {
        #[arg(add = ArgValueCandidates::new(task_worktree_candidates))]
        name: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn task_new_takes_a_wake_and_task_wake_shows_or_sets_it() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied())).unwrap()
        };
        match parse(&["task", "new", "w", "--wake", "15m"]).command {
            Some(Commands::Task {
                command: TaskCommands::New { wake, .. },
            }) => assert_eq!(wake.as_deref(), Some("15m")),
            _ => panic!("not task new"),
        }
        for (args, want) in [
            (&["task", "wake", "w"][..], None),
            (&["task", "wake", "w", "off"][..], Some("off")),
            (&["task", "wake", "w", "2h"][..], Some("2h")),
        ] {
            match parse(args).command {
                Some(Commands::Task {
                    command: TaskCommands::Wake { name, interval },
                }) => assert_eq!((name.as_str(), interval.as_deref()), ("w", want)),
                _ => panic!("not task wake"),
            }
        }
        // No flag for rotation: it is the profile's.
        assert!(Cli::try_parse_from(["plete", "task", "new", "w", "--rotate-turns", "5"]).is_err());
    }

    #[test]
    fn budget_mode_flags_take_only_their_values() {
        let Some(Commands::Task {
            command: TaskCommands::New { delegation, .. },
        }) = parse(&["task", "new", "x", "--budget-mode", "auto"]).command
        else {
            panic!("expected task new");
        };
        assert_eq!(delegation.budget_mode.as_deref(), Some("auto"));
        let Some(Commands::Task {
            command: TaskCommands::Subtree(TreeCommands::Budget { change, mode, .. }),
        }) = parse(&["task", "budget", "x", "--mode", "inherit"]).command
        else {
            panic!("expected task budget");
        };
        assert!(change.is_none());
        assert_eq!(mode.as_deref(), Some("inherit"));
        let Some(Commands::Task {
            command: TaskCommands::Subtree(TreeCommands::Budget { change, mode, .. }),
        }) = parse(&["task", "budget", "x", "+1h", "--mode", "off"]).command
        else {
            panic!("expected task budget");
        };
        assert!(change.is_some());
        assert_eq!(mode.as_deref(), Some("off"));
        let bad = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied())).is_err()
        };
        assert!(bad(&["task", "new", "x", "--budget-mode", "inherit"]));
        assert!(bad(&["task", "new", "x", "--budget-mode", "sometimes"]));
        assert!(bad(&["task", "budget", "x", "--mode", "sometimes"]));
    }

    #[test]
    fn the_hidden_classify_command_takes_a_task_and_a_level() {
        let Some(Commands::Budget {
            command: BudgetCommands::Classify { task, level, apply },
        }) = parse(&["budget", "classify", "m", "--level", "80"]).command
        else {
            panic!("expected budget classify");
        };
        assert_eq!((task.as_str(), level.as_str(), apply), ("m", "80", false));
        let bad = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("plete").chain(args.iter().copied())).is_err()
        };
        assert!(bad(&["budget", "classify", "m", "--level", "90"]));
        assert!(bad(&["budget", "classify", "m"]));
        // Hidden from help.
        use clap::CommandFactory;
        assert!(Cli::command()
            .find_subcommand("budget")
            .unwrap()
            .is_hide_set());
    }

    #[test]
    fn clap_offers_the_budget_modes_as_completions() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let task = cmd.find_subcommand("task").unwrap();
        let values = |sub: &str, arg: &str| -> Vec<String> {
            task.find_subcommand(sub)
                .unwrap()
                .get_arguments()
                .find(|a| a.get_id() == arg)
                .unwrap()
                .get_possible_values()
                .iter()
                .map(|v| v.get_name().to_string())
                .collect()
        };
        assert_eq!(values("new", "budget_mode"), ["on", "off", "auto"]);
        assert_eq!(values("budget", "mode"), ["on", "off", "auto", "inherit"]);
    }

    #[test]
    fn review_takes_a_pr_or_a_subcommand() {
        let Some(Commands::Review { pr, command, .. }) = parse(&["review", "55"]).command else {
            panic!("expected review");
        };
        assert_eq!(pr.as_deref(), Some("55"));
        assert!(command.is_none());
        let Some(Commands::Review { pr, repo, open, .. }) =
            parse(&["review", "#55", "--repo", "x", "--open"]).command
        else {
            panic!("expected review");
        };
        assert_eq!(
            (pr.as_deref(), repo.as_deref(), open),
            (Some("#55"), Some("x"), true)
        );
        let Some(Commands::Review { pr, command, .. }) = parse(&["review", "diff", "foo"]).command
        else {
            panic!("expected review");
        };
        assert!(pr.is_none());
        assert!(matches!(command, Some(ReviewCommands::Diff { review }) if review == "foo"));
        // A task's agent has one session: there is none to name.
        assert!(Cli::try_parse_from(["jeet", "task", "open", "foo", "--session", "s"]).is_err());
        assert!(matches!(
            parse(&["review", "open", "foo", "--session", "s"]).command,
            Some(Commands::Review {
                command: Some(ReviewCommands::Open {
                    session: Some(_),
                    ..
                }),
                ..
            })
        ));
        assert!(matches!(
            parse(&["review", "explore", "foo"]).command,
            Some(Commands::Review {
                command: Some(ReviewCommands::Explore { .. }),
                ..
            })
        ));
        assert!(Cli::try_parse_from(["plete", "review"]).is_err());
    }
}
