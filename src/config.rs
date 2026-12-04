use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::db::tasks::Role;
use crate::github::MergeMethod;
use crate::manager::budget::{self, Limits};
use crate::permissions;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_scan_roots")]
    pub scan_roots: Vec<String>,

    /// Command used to open files from the explorer (default: $VISUAL/$EDITOR, else `vim`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,

    /// The coding agent's harness: `harness = "claude-code"`, or a
    /// `[harness]` table with a `name` and a `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessConfig>,

    /// Coding agent command line (default: the harness's, `claude`). Kept
    /// for configs from before `harness`; `[harness] command` says the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,

    /// What `plete review` does besides checking the PR out.
    #[serde(default, skip_serializing_if = "ReviewConfig::is_empty")]
    pub review: ReviewConfig,

    /// How `plete pr merge` merges (`[merge]`).
    #[serde(default, skip_serializing_if = "MergeConfig::is_empty")]
    pub merge: MergeConfig,

    /// What `plete search` leaves out (`[search]`).
    #[serde(default, skip_serializing_if = "SearchConfig::is_empty")]
    pub search: SearchConfig,

    /// Minimum seconds between background fetches of the store (default:
    /// 300). `0` turns background syncing off; `plete sync` still works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_interval_secs: Option<u64>,

    /// What the assistant may do (`[assistant]`).
    #[serde(default, skip_serializing_if = "AssistantConfig::is_empty")]
    pub assistant: AssistantConfig,

    /// What `plete watch` looks at on GitHub (`[watch]`). Present, it also
    /// has the tasks list poll while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchConfig>,

    /// How tasks with a parent are watched over (`[managers]`).
    #[serde(default, skip_serializing_if = "managers_is_empty")]
    pub managers: Option<ManagersConfig>,

    /// How what is queued for an agent is rendered (`[messages]`).
    #[serde(default, skip_serializing_if = "MessagesConfig::is_empty")]
    pub messages: MessagesConfig,

    /// Where notifications go and which are sent (`[notify]`).
    #[serde(default, skip_serializing_if = "NotifyConfig::is_empty")]
    pub notify: NotifyConfig,

    /// The harness rules plete writes for each agent it starts
    /// (`[permissions]`).
    #[serde(default, skip_serializing_if = "PermissionsConfig::is_empty")]
    pub permissions: PermissionsConfig,

    /// What tasks do about pull requests, and how the tree of tasks under
    /// the assistant is kept in bounds (`[tasks]`).
    #[serde(default, skip_serializing_if = "GlobalTasksConfig::is_empty")]
    pub tasks: GlobalTasksConfig,

    /// The model each kind of agent runs (`[models]`).
    #[serde(default, skip_serializing_if = "ModelsConfig::is_empty")]
    pub models: ModelsConfig,

    /// How budgets are enforced (`[budget]`).
    #[serde(default, skip_serializing_if = "BudgetConfig::is_empty")]
    pub budget: BudgetConfig,
}

/// `harness` in config.toml: a name, or a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum HarnessConfig {
    /// `harness = "claude-code"`.
    Name(String),
    /// `[harness]` with `name = "claude-code"` and, to run something other
    /// than its default binary, `command = "/opt/bin/claude --verbose"`.
    Table {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Accept the agent's "trust this folder?" prompt in task
        /// directories under `$PLETE_HOME/tasks` (default: off).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_trust: Option<bool>,
        /// With `auto_trust`, accept it for reviews too, whose
        /// checkouts are other people's PR branches (default: off).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_trust_reviews: Option<bool>,
        /// Give each agent a wake channel (`plete inbox watch`), where its
        /// harness has one, so what is sent to it reaches it now rather
        /// than at the end of its turn (default: on).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wake: Option<bool>,
        /// Mend a wake channel that has stopped (default: `auto`): see
        /// [`WakeRepair`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wake_repair: Option<WakeRepair>,
    },
}

/// `[harness] wake_repair`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WakeRepair {
    /// A refused post backs off and is tried again, and a session without
    /// a working watcher is resumed to get one.
    Auto,
    /// A refused post turns the session's wake channel off for good.
    Off,
}

pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 300;

/// What a review's agent is asked, unless `[review] prompt` says.
pub const DEFAULT_REVIEW_PROMPT: &str = "Review pull request #{pr} ({url}). It is checked out \
at the PR's head in {worktree}. Read the change (`gh pr view {pr}`, `gh pr diff {pr}`) and the \
code around it, then list what is wrong or risky, most serious first, with file and line. Do \
not push, merge, approve or comment on the PR unless asked.";

/// `[review]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewConfig {
    /// The first prompt a review's agent is given, in its tmux pane:
    /// `{pr}`, `{url}` and `{worktree}` are substituted. Unset, a prompt
    /// asking it to review the PR in its worktree ([`DEFAULT_REVIEW_PROMPT`]).
    /// The PR's branch and title are never pasted in: whoever opened the
    /// PR wrote those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,

    /// Deprecated: shell command run headless in the background from the
    /// new worktree instead of the review agent, e.g.
    /// `claude -p "/review-pr {pr}"`. `{pr}` and `{url}` are substituted; the
    /// PR's branch, base and title arrive as environment variables instead,
    /// because a branch name from a fork is not safe to paste into a shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,

    /// Desktop notification when the command finishes (default: on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,

    /// Review agents that may run at once, apart from `[managers]
    /// max_live` (default: 2). Over it, a review waits for one to end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_live: Option<u32>,

    /// Busy time each review asked of an agent in the tree may take, e.g.
    /// `"30m"` or `"1h"` (default: `"1h"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,

    /// Turns each review asked of an agent in the tree may take (default:
    /// 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,

    /// Whether a review's agent may only read (default: off). On, it runs
    /// only `plete ls`, `plete path` and `plete prs` (and `plete report` when a
    /// task asked), and is denied every push and commenting or reviewing
    /// through the API. Off, it is gated like whoever asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

pub const DEFAULT_REVIEW_MAX_LIVE: u32 = 2;
pub const DEFAULT_REVIEW_TIME: &str = "1h";
pub const DEFAULT_REVIEW_TURNS: u32 = 20;

/// `[review]`'s limits, checked and with their defaults filled in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewPolicy {
    pub max_live: u32,
    /// What each review may spend: both units always set.
    pub budget: Limits,
}

impl ReviewConfig {
    fn is_empty(&self) -> bool {
        self.prompt.is_none()
            && self.command.is_none()
            && self.notify.is_none()
            && self.max_live.is_none()
            && self.time.is_none()
            && self.turns.is_none()
            && self.read_only.is_none()
    }

    pub fn read_only(&self) -> bool {
        self.read_only.unwrap_or(false)
    }

    /// `max_live`, or its default, checked alone: a mistake in `time` or
    /// `turns` does not hold back starts that wait on it.
    pub fn max_live(&self) -> Result<u32> {
        match self.max_live {
            Some(0) => bail!("[review] max_live = 0 allows nothing; give at least 1"),
            Some(n) => Ok(n),
            None => Ok(DEFAULT_REVIEW_MAX_LIVE),
        }
    }

    /// `max_live`, `time` and `turns` with their defaults, checked where
    /// they are used, as `[managers]` is: 0 and a time that does not parse
    /// are refused.
    pub fn policy(&self) -> Result<ReviewPolicy> {
        let max_live = self.max_live()?;
        let turns = match self.turns {
            Some(0) => bail!("[review] turns = 0 allows nothing; give at least 1"),
            Some(n) => n,
            None => DEFAULT_REVIEW_TURNS,
        };
        let time = self.time.as_deref().unwrap_or(DEFAULT_REVIEW_TIME);
        let secs = match budget::parse_part(time) {
            Ok(budget::BudgetPart::Secs(secs)) => secs,
            Ok(budget::BudgetPart::Turns(_)) => {
                bail!(
                    "[review] time: {time} is turns; give a time (30m or 1h), and turns as `turns`"
                )
            }
            Err(e) => bail!("[review] time: {e}"),
        };
        Ok(ReviewPolicy {
            max_live,
            budget: Limits {
                secs: Some(secs),
                turns: Some(i64::from(turns)),
            },
        })
    }

    /// The review agent's first prompt, before substitution.
    pub fn prompt(&self) -> &str {
        self.prompt
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(DEFAULT_REVIEW_PROMPT)
    }

    /// The configured command, if it says anything.
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref().filter(|c| !c.trim().is_empty())
    }

    pub fn notify(&self) -> bool {
        self.notify.unwrap_or(true)
    }
}

/// `[search]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchConfig {
    /// Path prefixes (`~` expanded) whose documents `plete search` never
    /// indexes or shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,

    /// Repository filters, as `jeet ls` takes them, left out of every
    /// search scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_repos: Option<Vec<String>>,
}

impl SearchConfig {
    fn is_empty(&self) -> bool {
        self.exclude.is_none() && self.exclude_repos.is_none()
    }

    /// `exclude` as paths, `~` expanded.
    pub fn excluded_paths(&self) -> Vec<PathBuf> {
        let list = self.exclude.as_deref().unwrap_or_default();
        list.iter().map(|p| expand_path(p)).collect()
    }

    /// `exclude_repos`, as written.
    pub fn excluded_repos(&self) -> &[String] {
        self.exclude_repos.as_deref().unwrap_or_default()
    }
}

/// `[merge]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MergeConfig {
    /// Merge method used when `--method` is not given and the repository
    /// allows it; otherwise the repository's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<MergeMethod>,
}

impl MergeConfig {
    fn is_empty(&self) -> bool {
        self.method.is_none()
    }
}

/// `[assistant]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AssistantConfig {
    /// Capabilities the assistant may use, e.g. `task.create`. Nothing is
    /// allowed unless listed here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,

    /// Capabilities it is denied: [`ASSISTANT_DEFAULT_ON`] ones it would
    /// hold without being listed, and any `allow` names; a denied one wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,

    /// Desktop notification for each action it takes (default: on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,

    /// What `plete watch` does with each GitHub event (`[[assistant.rules]]`):
    /// the first rule that matches decides; none matching, it is notified.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,

    /// Whether what plete's agents and events address to the assistant is
    /// pushed into its sessions, as before (default: off). Off, it is kept
    /// for `plete brief`, and the user's next prompt carries a line saying
    /// what is new; nothing starts a session for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<bool>,
}

impl AssistantConfig {
    fn is_empty(&self) -> bool {
        self.allow.is_empty()
            && self.deny.is_empty()
            && self.notify.is_none()
            && self.rules.is_empty()
            && self.push.is_none()
    }

    /// What the assistant may do: `allow`, with [`ASSISTANT_DEFAULT_ON`]
    /// added, less `deny`. Every read of the assistant's list goes through
    /// this.
    pub fn effective_allow(&self) -> Vec<String> {
        let mut list = self.allow.clone();
        for name in ASSISTANT_DEFAULT_ON {
            if !list.iter().any(|a| permissions::is(a, name)) {
                list.push(name.to_string());
            }
        }
        list.retain(|a| {
            let Some(held) = permissions::capability(a.trim()) else {
                return true;
            };
            !self.deny.iter().any(|d| permissions::is(d, held.name))
        });
        list
    }

    pub fn notify(&self) -> bool {
        self.notify.unwrap_or(true)
    }

    pub fn push(&self) -> bool {
        self.push.unwrap_or(false)
    }
}

/// `[notify]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NotifyConfig {
    /// The backends each notification is sent through (default:
    /// `["desktop"]`); `[]` sends nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Vec<String>>,

    /// The program the `command` backend runs, split like `agent`, with the
    /// notification in its environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,

    /// Notifications sent in any hour before the rest fold into one "N
    /// more" (default: 6); 0 never folds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_per_hour: Option<u32>,

    /// Which notifications are sent (`[[notify.rules]]`): the first rule
    /// that matches decides; none matching, it is sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<NotifyRule>,

    /// Whether plete itself tells the user of the questions, blocks, dones
    /// and stuck work in the tree (default: on); `[[notify.rules]]` filter
    /// them as any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<bool>,

    /// Minutes a blocked report stays open before it is stuck (default: 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck_blocked_mins: Option<u64>,

    /// Failed CI runs in a row on one PR that make it stuck (default: 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck_ci_failures: Option<u32>,

    /// The terminal `plete open` starts when no plete screen is open: a name
    /// plete knows (`ghostty`, `terminal`, ...), a command that the plete
    /// command line is appended to, or `none` to never start one (default:
    /// the platform's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,

    /// The `slack` backend (`[notify.slack]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack: Option<SlackConfig>,

    /// The `ntfy` backend (`[notify.ntfy]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy: Option<NtfyConfig>,

    /// The emoji shown for a kind of notification (`[notify.emoji]`,
    /// `question = "🤔"`); `""` shows none. The kinds are `notify::style`'s.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub emoji: BTreeMap<String, String>,
}

/// `[notify.slack]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlackConfig {
    /// The user's Slack member id (`U…`): notifications come to them as
    /// a direct message from the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// `[notify.ntfy]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NtfyConfig {
    /// The ntfy server (default: [`DEFAULT_NTFY_SERVER`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The topic notifications are published to. On a public server
    /// anyone who knows it can read them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
}

pub const DEFAULT_NTFY_SERVER: &str = "https://ntfy.sh";

pub const DEFAULT_NOTIFY_VIA: &str = "desktop";
pub const DEFAULT_NOTIFY_MAX_PER_HOUR: u32 = 6;
pub const DEFAULT_NOTIFY_STUCK_BLOCKED_MINS: u64 = 30;
pub const DEFAULT_NOTIFY_STUCK_CI_FAILURES: u32 = 2;

impl NotifyConfig {
    fn is_empty(&self) -> bool {
        self.via.is_none()
            && self.command.is_none()
            && self.max_per_hour.is_none()
            && self.rules.is_empty()
            && self.terminal.is_none()
            && self.events.is_none()
            && self.stuck_blocked_mins.is_none()
            && self.stuck_ci_failures.is_none()
            && self.slack.is_none()
            && self.ntfy.is_none()
            && self.emoji.is_empty()
    }

    /// `[notify.emoji]`; [`crate::notify::check`] refuses a key that names
    /// no kind.
    pub fn emoji(&self) -> &BTreeMap<String, String> {
        &self.emoji
    }

    pub fn events(&self) -> bool {
        self.events.unwrap_or(true)
    }

    pub fn stuck_blocked_mins(&self) -> u64 {
        self.stuck_blocked_mins
            .unwrap_or(DEFAULT_NOTIFY_STUCK_BLOCKED_MINS)
    }

    /// At least one: zero would make every PR stuck.
    pub fn stuck_ci_failures(&self) -> u32 {
        self.stuck_ci_failures
            .unwrap_or(DEFAULT_NOTIFY_STUCK_CI_FAILURES)
            .max(1)
    }

    pub fn via(&self) -> Vec<String> {
        match &self.via {
            Some(via) => via.clone(),
            None => vec![DEFAULT_NOTIFY_VIA.to_string()],
        }
    }

    pub fn command(&self) -> Option<&str> {
        self.command.as_deref().filter(|c| !c.trim().is_empty())
    }

    pub fn max_per_hour(&self) -> u32 {
        self.max_per_hour.unwrap_or(DEFAULT_NOTIFY_MAX_PER_HOUR)
    }

    /// `[notify.slack] user`, if set.
    pub fn slack_user(&self) -> Option<&str> {
        self.slack
            .as_ref()?
            .user
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
    }

    /// `[notify.ntfy] server`, without a trailing `/`, or ntfy.sh.
    pub fn ntfy_server(&self) -> &str {
        self.ntfy
            .as_ref()
            .and_then(|n| n.server.as_deref())
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_NTFY_SERVER)
    }

    /// `[notify.ntfy] topic`, if set.
    pub fn ntfy_topic(&self) -> Option<&str> {
        self.ntfy
            .as_ref()?
            .topic
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }
}

/// One `[[notify.rules]]` entry. Each list left empty matches anything;
/// one that is not matches only a notification with one of its values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyRule {
    /// Kinds of notification, e.g. `question` or `review`.
    #[serde(default)]
    pub kind: Vec<String>,
    /// Where it comes from: `assistant`, `manager`, `task` or `review`.
    #[serde(default)]
    pub level: Vec<NotifyLevel>,
    /// The slugs of the tasks it comes from.
    #[serde(default)]
    pub task: Vec<String>,
    pub action: NotifyAction,
}

/// Where a notification comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    Assistant,
    Manager,
    Task,
    Review,
}

/// What a `[[notify.rules]]` entry does with what it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyAction {
    Notify,
    Ignore,
}

/// One `[[assistant.rules]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// The kinds of event it is for; empty for any.
    #[serde(default)]
    pub on: Vec<EventKind>,
    /// Repositories it is for, as `owner/repo` with `*` for either part;
    /// empty for any.
    #[serde(default)]
    pub repos: Vec<String>,
    /// Authors of the pull request or issue it is for, with `*` globs; empty
    /// for any. An event whose author is not known never matches when this
    /// is set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// The `reason` GitHub gave for the event, with `*` globs; empty for
    /// any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    pub action: RuleAction,
}

/// What a GitHub event is about, as `plete watch` tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    ReviewRequested,
    Mention,
    Comment,
    CiFailed,
    CiPassed,
    PrMerged,
    PrClosed,
    Assigned,
    ProjectItemChanged,
}

/// What a rule does with the events it matches: `action = "assistant"`,
/// `"task"`, `"review"`, `"notify"`, `"ignore"`, `"task:<slug>"` or `"manager:<slug>"`
/// (the same as `task:<slug>`) in config.toml; `{ task = "<slug>" }` and
/// `{ manager = "<slug>" }` are read too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    /// Hand it to the assistant, which decides what to do within what it is
    /// allowed.
    Assistant,
    /// Send it to the task whose pull request it is about; to the assistant
    /// when no task has it.
    Task,
    /// For a review request, start the review as `plete review <pr>` does,
    /// opening nothing, and tell the user how to open it. Any other event
    /// is notified, as is a request that is not the user's to review.
    Review,
    /// A notification to the user, nothing more: the one way a raw GitHub
    /// event tells them.
    Notify,
    /// Drop it. It is kept in the log of what was not pushed, for `plete
    /// brief`.
    Ignore,
    /// Hand it to the task with this slug, which acts within its own grant
    /// and subtree. The slug is looked up as each event is sent, not when
    /// config.toml is read: with no active task of that slug, the event
    /// goes to the assistant.
    Slug(String),
}

impl RuleAction {
    /// The action `text` names, as config.toml writes it.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "assistant" => return Ok(RuleAction::Assistant),
            "task" => return Ok(RuleAction::Task),
            "review" => return Ok(RuleAction::Review),
            "notify" => return Ok(RuleAction::Notify),
            "ignore" => return Ok(RuleAction::Ignore),
            _ => {}
        }
        let Some((form, slug)) = text
            .strip_prefix("task:")
            .map(|s| ("task", s))
            .or_else(|| text.strip_prefix("manager:").map(|s| ("manager", s)))
        else {
            bail!(
                "unknown rule action `{text}`: expected assistant, task, review, notify, ignore, task:<slug> or manager:<slug>"
            );
        };
        let slug = slug.trim();
        if slug.is_empty() {
            bail!("rule action `{text}` names no task: write {form}:<slug>");
        }
        Ok(RuleAction::Slug(slug.to_string()))
    }
}

impl std::fmt::Display for RuleAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RuleAction::Assistant => f.write_str("assistant"),
            RuleAction::Task => f.write_str("task"),
            RuleAction::Review => f.write_str("review"),
            RuleAction::Notify => f.write_str("notify"),
            RuleAction::Ignore => f.write_str("ignore"),
            RuleAction::Slug(slug) => write!(f, "task:{slug}"),
        }
    }
}

impl Serialize for RuleAction {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RuleAction {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        /// The inline table form: exactly one of the two keys.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Table {
            task: Option<String>,
            manager: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            Text(String),
            Table(Table),
        }
        let text = match Form::deserialize(deserializer)? {
            Form::Text(text) => text,
            Form::Table(Table {
                task: Some(slug),
                manager: None,
            }) => format!("task:{slug}"),
            Form::Table(Table {
                task: None,
                manager: Some(slug),
            }) => format!("manager:{slug}"),
            Form::Table(_) => {
                return Err(D::Error::custom(
                    "rule action table needs exactly one of `task` or `manager`: write { task = \"<slug>\" }",
                ));
            }
        };
        RuleAction::parse(&text).map_err(|e| D::Error::custom(format!("{e:#}")))
    }
}

/// `[watch]` in config.toml.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchConfig {
    /// Only events from these repositories (`owner/repo`, `*` for either
    /// part); empty for every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,

    /// GitHub Projects whose items are watched for changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectRef>,

    /// Seconds between polls of your open PRs' checks and the projects
    /// (default: 120); `0` stops the tasks list polling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<u64>,

    /// Seconds between asks for notifications (default: 60); `0` for no
    /// faster than `interval_secs`. GitHub's own `X-Poll-Interval` is the
    /// floor, whatever this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications_interval_secs: Option<u64>,
}

pub const DEFAULT_WATCH_INTERVAL_SECS: u64 = 120;
pub const DEFAULT_NOTIFICATIONS_INTERVAL_SECS: u64 = 60;

impl WatchConfig {
    pub fn interval_secs(&self) -> u64 {
        self.interval_secs.unwrap_or(DEFAULT_WATCH_INTERVAL_SECS)
    }

    /// Seconds between asks for notifications: `interval_secs` when
    /// `notifications_interval_secs` is 0.
    pub fn notifications_interval_secs(&self) -> u64 {
        match self
            .notifications_interval_secs
            .unwrap_or(DEFAULT_NOTIFICATIONS_INTERVAL_SECS)
        {
            0 => self.interval_secs(),
            secs => secs,
        }
    }

    /// How often `plete watch --once` is to run: the smaller of the two
    /// intervals; 0 when `interval_secs` is 0.
    pub fn tick_secs(&self) -> u64 {
        match self.interval_secs() {
            0 => 0,
            secs => secs.min(self.notifications_interval_secs()),
        }
    }
}

/// `[managers]` in config.toml: where the tree's keys lived before
/// `[tasks]`, still read for each key `[tasks]` does not set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ManagersConfig {
    /// Minutes a task with a parent may sit idle before its parent is told
    /// (default: 10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_report_mins: Option<u64>,

    /// How deep the tree under the assistant goes, the assistant being 0
    /// (default: no limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u32>,

    /// Active tasks a manager may have under it, unless it was given fewer
    /// (default: 6). The assistant has no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_children: Option<u32>,

    /// Tasks under the assistant whose agents may run at once (default: 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_live: Option<u32>,

    /// The budget a manager, or a task under one, gets unless given one,
    /// e.g. `"4h"` or `"2h,40turns"` (default: `"4h"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_budget: Option<String>,

    /// What a new worker may do unless given `--allow` (default: every
    /// capability but [`NAMED_ONLY`], held ones too; each list above it
    /// still cuts it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_default: Option<Vec<String>>,

    /// What a new manager may do unless given `--allow` (default: every
    /// capability but [`NAMED_ONLY`], held ones too; each list above it
    /// still cuts it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_default: Option<Vec<String>>,

    /// Capabilities, besides [`HELD_FLOOR`], that are logged and notified
    /// when a grant names them (`--allow`, `plete task grant`). The
    /// default grant holds them too and records nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<String>>,
}

impl ManagersConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn managers_is_empty(managers: &Option<ManagersConfig>) -> bool {
    managers.as_ref().is_none_or(ManagersConfig::is_empty)
}

/// `[messages]` in config.toml.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesConfig {
    /// How each level's queue is rendered when it is posted or handed over
    /// at a Stop (default: `quiet` for both).
    #[serde(default, skip_serializing_if = "RenderConfig::is_empty")]
    pub render: RenderConfig,

    /// Minutes a queue of nothing but digest items is held for, unless
    /// something else is queued (default: 15).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest_mins: Option<u64>,

    /// Minutes an ask may go unanswered before it is posted to its holder
    /// again, once (default: 15; 0 never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reask_mins: Option<u64>,

    /// Minutes an ask may go unanswered before the user is told, once
    /// (default: 60; 0 never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_mins: Option<u64>,
}

/// `[messages] render`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderConfig {
    /// For the assistant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Render>,
    /// For every manager; there is no setting for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managers: Option<Render>,
}

impl RenderConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How a queue is rendered: `[messages] render`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Render {
    /// A header, then each item by its class: whole, as a line, or in a digest.
    Quiet,
    /// Every item whole, as it was queued.
    Full,
}

pub const DEFAULT_DIGEST_MINS: u64 = 15;
pub const DEFAULT_REASK_MINS: u64 = 15;
pub const DEFAULT_ESCALATE_MINS: u64 = 60;

/// `mins` in seconds, or None for 0: off.
fn mins_secs(mins: u64) -> Option<i64> {
    (mins > 0).then(|| i64::try_from(mins.saturating_mul(60)).unwrap_or(i64::MAX))
}

impl MessagesConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// `[permissions]` in config.toml: rules added to the settings plete
/// generates for each launch. They add to plete's own and never remove one:
/// a rule plete denies stays denied, as the harness's deny wins over any
/// allow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsConfig {
    /// Whether work tasks push without asking (default: `branches`: to
    /// `origin`, plain or with a lease; default branches stay denied by
    /// `guards` or the classifier; `ask` prompts for every push).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushPolicy>,
    /// Tell the harness's auto-mode classifier what a plete agent's routine
    /// work is (default: on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_context: Option<bool>,
    /// Extra rules for work tasks (`[permissions.task]`).
    #[serde(default, skip_serializing_if = "RoleRules::is_empty")]
    pub task: RoleRules,
    /// Extra rules for managers (`[permissions.manager]`).
    #[serde(default, skip_serializing_if = "RoleRules::is_empty")]
    pub manager: RoleRules,
    /// Extra rules for the assistant (`[permissions.assistant]`).
    #[serde(default, skip_serializing_if = "RoleRules::is_empty")]
    pub assistant: RoleRules,
    /// Extra rules for reviews' agents (`[permissions.review]`).
    #[serde(default, skip_serializing_if = "RoleRules::is_empty")]
    pub review: RoleRules,
    /// Whether plete denies every agent it launches force-pushes, merges
    /// outside `plete pr merge` and pushes to default branches, and a
    /// manager committing and pushing too (default: off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guards: Option<bool>,

    /// Whether agents may force-push their own branches (default: true).
    /// With `guards`, false denies every force push too; whichever it is,
    /// a push to a default branch, `--mirror`, `--all`, merges and
    /// repository settings stay denied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_push: Option<bool>,
}

impl PermissionsConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn push(&self) -> PushPolicy {
        self.push.unwrap_or(PushPolicy::Branches)
    }

    pub fn classifier_context(&self) -> bool {
        self.classifier_context.unwrap_or(true)
    }

    pub fn guards(&self) -> bool {
        self.guards.unwrap_or(false)
    }

    pub fn force_push(&self) -> bool {
        self.force_push.unwrap_or(true)
    }
}

/// `[permissions] push`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushPolicy {
    /// Work tasks push to `origin` without asking, plain or
    /// `--force-with-lease`; default branches and plain force stay denied.
    Branches,
    /// Pushes are left to the harness, which asks.
    Ask,
}

/// `[permissions.<role>]`: the harness's own rules, added as written, e.g.
/// `Bash(gh pr view:*)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRules {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

impl RoleRules {
    pub(crate) fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }
}

/// The least a task may be woken at, whatever `[tasks] min_wake` says.
pub const MIN_WAKE_SECS: i64 = 60;

/// An interval as `15m`: a whole number and `s`, `m`, `h` or `d`, in
/// seconds.
pub fn parse_interval(text: &str) -> Result<i64> {
    let text = text.trim();
    let Some(unit) = text.chars().last() else {
        bail!("give an interval such as 15m (s, m, h or d)");
    };
    let per = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => bail!("{text:?} is no interval: write a whole number and s, m, h or d, as 15m"),
    };
    let number = &text[..text.len() - 1];
    match number.parse::<i64>() {
        Ok(n) if n > 0 => n
            .checked_mul(per)
            .ok_or_else(|| anyhow!("{text:?} is too long an interval")),
        _ => bail!("{text:?} is no interval: write a whole number and s, m, h or d, as 15m"),
    }
}

/// A wake interval as a profile or `--wake` writes it, in seconds; `off`
/// is none. Not below [`MIN_WAKE_SECS`] (the profile's check, which knows
/// no config).
pub fn parse_wake(text: &str) -> Result<Option<i64>> {
    if text.trim() == "off" {
        return Ok(None);
    }
    let secs = parse_interval(text)?;
    if secs < MIN_WAKE_SECS {
        bail!("{text:?} is too often: the least is 1m");
    }
    Ok(Some(secs))
}

/// A wake interval as `15m`, or `off`.
pub fn interval_label(secs: Option<i64>) -> String {
    match secs {
        None => "off".into(),
        Some(s) if s % 86400 == 0 => format!("{}d", s / 86400),
        Some(s) if s % 3600 == 0 => format!("{}h", s / 3600),
        Some(s) if s % 60 == 0 => format!("{}m", s / 60),
        Some(s) => format!("{s}s"),
    }
}

impl Config {
    /// The shortest wake interval: `[tasks] min_wake`, at least a minute.
    pub fn min_wake_secs(&self) -> Result<i64> {
        match &self.tasks.min_wake {
            Some(text) => Ok(parse_interval(text)
                .map_err(|e| anyhow!("[tasks] min_wake: {e}"))?
                .max(MIN_WAKE_SECS)),
            None => Ok(MIN_WAKE_SECS),
        }
    }

    /// [`parse_wake`], and not under `[tasks] min_wake`.
    pub fn wake_secs(&self, text: &str) -> Result<Option<i64>> {
        let Some(secs) = parse_wake(text)? else {
            return Ok(None);
        };
        let floor = self.min_wake_secs()?;
        if secs < floor {
            bail!(
                "{text:?} is too often: `[tasks] min_wake` is {}",
                self.tasks.min_wake.as_deref().unwrap_or("1m")
            );
        }
        Ok(Some(secs))
    }
}

/// `[tasks]` in config.toml, and in a project's `project.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TasksConfig {
    /// What a work task does once its work is pushed (default: `draft`).
    /// A project's, then `plete task new --pr`, override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrMode>,
}

/// `[tasks]` in config.toml: a project's [`TasksConfig`], and the tree's
/// limits and defaults. Each tree key, unset here, is read from
/// `[managers]`, where it used to live.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalTasksConfig {
    /// As [`TasksConfig::pr`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrMode>,

    /// Minutes a task with a parent may sit idle before its parent is told
    /// (default: 10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_report_mins: Option<u64>,

    /// How deep the tree under the assistant goes, the assistant being 0
    /// (default: no limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u32>,

    /// Active tasks a task may have under it, unless it was given fewer
    /// (default: 6). The assistant has no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_children: Option<u32>,

    /// Tasks under the assistant whose agents may run at once (default: 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_live: Option<u32>,

    /// The budget a task under another task gets unless given one, e.g.
    /// `"4h"` or `"2h,40turns"` (default: `"4h"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_budget: Option<String>,

    /// What a new task may do unless given `--allow` (default: every
    /// capability but [`NAMED_ONLY`]); `[managers] worker_default` before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_allow: Option<Vec<String>>,

    /// The shortest interval a task may be woken at, e.g. `"5m"` (default,
    /// and least: `"1m"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_wake: Option<String>,

    /// Capabilities, besides [`HELD_FLOOR`], that pass down only when named
    /// and are logged and notified when granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<String>>,

    /// What `plete task archive` does on GitHub for a task that is done and
    /// linked to an issue (default: `none`): `comment` says so on the issue,
    /// `close` also closes it as completed. `--comment-issue` and
    /// `--close-issue` override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_archive_issue: Option<ArchiveIssue>,
}

/// What archiving a done task does to its issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveIssue {
    None,
    Comment,
    Close,
}

impl GlobalTasksConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A work task's PR policy: `[tasks] pr`, or `plete task new --pr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PrMode {
    /// Open a ready pull request once the work is pushed and checks pass.
    Auto,
    /// Open it as a draft; mark it ready only when asked.
    Draft,
    /// Open none; ask the parent, or the user, first.
    Ask,
}

/// The PR policy of a task that none of the config or the task names.
pub const DEFAULT_PR_MODE: PrMode = PrMode::Draft;

impl PrMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PrMode::Auto => "auto",
            PrMode::Draft => "draft",
            PrMode::Ask => "ask",
        }
    }

    pub fn parse(s: &str) -> Option<PrMode> {
        match s {
            "auto" => Some(PrMode::Auto),
            "draft" => Some(PrMode::Draft),
            "ask" => Some(PrMode::Ask),
            _ => None,
        }
    }
}

/// Grows by auto before the classifier is no longer asked, unless `[budget]
/// max_grows` says otherwise.
pub const DEFAULT_MAX_GROWS: u32 = 3;

/// `[budget]` in config.toml: the budget mode and, for `auto`, the
/// classifier and the bounds on its growth. Each value is checked where it
/// is used ([`Config::budget_policy`]), so a typo breaks budgets and not the
/// whole config. Only the mode string and zero values are refused lazily; a
/// misspelt key or a negative number still fails the config load, as in the
/// other sections.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetConfig {
    /// `"on"` (default): a budget warns at 80% and pauses at 100%. `"off"`:
    /// limits are recorded and inert. `"auto"`: at 80% and at 100% a
    /// classifier decides whether to grow the limit, stop the task or ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,

    /// Grows by auto before the classifier is no longer asked and the row
    /// is held as under `on` (default: 3). A person's change restarts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_grows: Option<u32>,

    /// A multiple: auto never grows a limit past this many times what a
    /// person set (default: 3). A person's change restarts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_growth: Option<u32>,

    /// The model the classifier runs, as `{model}` in its command (default:
    /// `"haiku"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_model: Option<String>,

    /// The classifier's command line, `{model}` substituted (default: the
    /// harness's tool-less one-shot mode; a harness without one needs this).
    /// It reads the prompt on stdin and prints one JSON object. It runs with
    /// plete's own variables (`PLETE_*`, `JEET_*`)
    /// removed from its environment and nothing else, so its login works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_command: Option<String>,

    /// Seconds the classifier may take (default: 90); over a day is a day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_timeout_secs: Option<u64>,
}

impl BudgetConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// [`BudgetConfig`] with its defaults filled in and checked.
#[allow(dead_code)] // read by the override surfaces and enforcement that follow
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetPolicy {
    pub mode: budget::Mode,
    pub max_grows: u32,
    pub max_growth: u32,
    pub classifier_model: String,
    pub classifier_command: Option<String>,
    pub classifier_timeout_secs: u64,
}

/// `[models]` in config.toml: the model each kind of agent is launched
/// with, as `--model`, unless its command line already names one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

impl ModelsConfig {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The model for an agent of `role`, if one is set.
    pub fn for_role(&self, role: Role) -> Option<&str> {
        let model = match role {
            Role::Work => &self.task,
            Role::Planner => &self.manager,
            // A chat with the user, as the assistant's are.
            Role::Assistant | Role::Setup => &self.assistant,
        };
        model.as_deref().map(str::trim).filter(|m| !m.is_empty())
    }

    /// The model for a review's agent, if one is set.
    pub fn review(&self) -> Option<&str> {
        self.review
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    }
}

pub const DEFAULT_IDLE_REPORT_MINS: u64 = 10;
pub const DEFAULT_MAX_CHILDREN: u32 = 6;
pub const DEFAULT_MAX_LIVE: u32 = 8;
pub const DEFAULT_BUDGET: &str = "4h";

/// Capabilities that are always held, whatever `[managers] held` says: a
/// grant that names one by hand is logged and notified.
pub const HELD_FLOOR: &[&str] = &["pr.merge", "pr.comment", "pr.review", "task.delete"];

/// Capabilities no default grant holds unless the user names them in
/// `[managers] worker_default` or `manager_default`: given by name only.
pub const NAMED_ONLY: &[&str] = &["assistant.interrupt", "issue.create", "plete.read"];

/// Capabilities the assistant holds without `[assistant] allow` listing
/// them, unless `[assistant] deny` does.
pub const ASSISTANT_DEFAULT_ON: &[&str] = &[
    "issue.create",
    "task.create",
    "task.send",
    "task.archive",
    "worktree.add",
    "review.start",
    "project.read",
    "repo.clone",
];

/// The tree's keys in `[tasks]` (or `[managers]`), checked and with their
/// defaults filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerPolicy {
    /// `None`: no limit.
    pub max_depth: Option<u32>,
    pub max_children: u32,
    pub max_live: u32,
    pub default_budget: Limits,
    pub worker_default: Vec<&'static str>,
    pub manager_default: Vec<&'static str>,
    /// [`HELD_FLOOR`] and `[managers] held`.
    pub held: Vec<&'static str>,
}

/// A GitHub Project: `{ owner = "acme", number = 3 }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    pub owner: String,
    pub number: u64,
}

fn default_scan_roots() -> Vec<String> {
    vec!["~/Projects".into(), "~/code".into()]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            scan_roots: default_scan_roots(),
            editor: None,
            harness: None,
            agent: None,
            review: ReviewConfig::default(),
            merge: MergeConfig::default(),
            search: SearchConfig::default(),
            sync_interval_secs: None,
            assistant: AssistantConfig::default(),
            watch: None,
            managers: None,
            messages: MessagesConfig::default(),
            notify: NotifyConfig::default(),
            permissions: PermissionsConfig::default(),
            tasks: GlobalTasksConfig::default(),
            models: ModelsConfig::default(),
            budget: BudgetConfig::default(),
        }
    }
}

impl Config {
    /// Editor command line, honouring `PLETE_EDITOR`, then config, then `$VISUAL`/`$EDITOR`.
    pub fn editor_command(&self) -> String {
        first_set(
            [
                env_non_empty("PLETE_EDITOR"),
                self.editor.clone(),
                plain_env_non_empty("VISUAL"),
                plain_env_non_empty("EDITOR"),
            ],
            "vim",
        )
    }

    /// The harness config.toml names, if it names one.
    pub fn harness_name(&self) -> Option<&str> {
        let name = match &self.harness {
            Some(HarnessConfig::Name(name)) => Some(name),
            Some(HarnessConfig::Table { name, .. }) => name.as_ref(),
            None => None,
        };
        name.map(|n| n.trim()).filter(|n| !n.is_empty())
    }

    /// `[harness] auto_trust` and `auto_trust_reviews`, both off unless
    /// set.
    pub fn auto_trust(&self) -> (bool, bool) {
        match &self.harness {
            Some(HarnessConfig::Table {
                auto_trust,
                auto_trust_reviews,
                ..
            }) => (
                auto_trust.unwrap_or(false),
                auto_trust.unwrap_or(false) && auto_trust_reviews.unwrap_or(false),
            ),
            _ => (false, false),
        }
    }

    /// `[harness] wake`, on unless set off.
    pub fn wake(&self) -> bool {
        match &self.harness {
            Some(HarnessConfig::Table { wake, .. }) => wake.unwrap_or(true),
            _ => true,
        }
    }

    /// `[harness] wake_repair`: on unless set `off`, or the wake channel is.
    pub fn wake_repair(&self) -> bool {
        match &self.harness {
            Some(HarnessConfig::Table { wake_repair, .. }) => {
                self.wake() && wake_repair.unwrap_or(WakeRepair::Auto) == WakeRepair::Auto
            }
            _ => true,
        }
    }

    /// Whether what is queued for a task of `role` is rendered quietly: the
    /// assistant's and the planners', unless `[messages] render` says `full`
    /// for them. A work task's never is.
    pub fn quiet_for(&self, role: Role) -> bool {
        match role {
            Role::Assistant => {
                self.messages.render.assistant.unwrap_or(Render::Quiet) == Render::Quiet
            }
            Role::Planner => {
                self.messages.render.managers.unwrap_or(Render::Quiet) == Render::Quiet
            }
            Role::Work | Role::Setup => false,
        }
    }

    /// `[messages] digest_mins`, in seconds.
    pub fn digest_secs(&self) -> i64 {
        let mins = self.messages.digest_mins.unwrap_or(DEFAULT_DIGEST_MINS);
        i64::try_from(mins.saturating_mul(60)).unwrap_or(i64::MAX)
    }

    /// `[messages] reask_mins`, in seconds; None when it is off.
    pub fn reask_secs(&self) -> Option<i64> {
        mins_secs(self.messages.reask_mins.unwrap_or(DEFAULT_REASK_MINS))
    }

    /// `[messages] escalate_mins`, in seconds; None when it is off.
    pub fn escalate_secs(&self) -> Option<i64> {
        mins_secs(self.messages.escalate_mins.unwrap_or(DEFAULT_ESCALATE_MINS))
    }

    /// Coding agent command line, honouring `PLETE_AGENT`, then `[harness]
    /// command`, then `agent`, then the harness's `default`.
    pub fn agent_command(&self, default: Option<&str>) -> Option<String> {
        let command = match &self.harness {
            Some(HarnessConfig::Table { command, .. }) => command.clone(),
            _ => None,
        };
        [env_non_empty("PLETE_AGENT"), command, self.agent.clone()]
            .into_iter()
            .flatten()
            .find(|v| !v.trim().is_empty())
            .or(default.map(str::to_string))
    }

    /// Background sync throttle, honouring `PLETE_SYNC_INTERVAL_SECS`, then
    /// config. An unparseable override is ignored rather than fatal.
    pub fn sync_interval_secs(&self) -> u64 {
        env_non_empty("PLETE_SYNC_INTERVAL_SECS")
            .and_then(|v| v.trim().parse().ok())
            .or(self.sync_interval_secs)
            .unwrap_or(DEFAULT_SYNC_INTERVAL_SECS)
    }

    /// `[tasks] idle_report_mins`, else `[managers]`'s, else the default.
    pub fn idle_report_mins(&self) -> u64 {
        self.tasks
            .idle_report_mins
            .or(self.managers.as_ref().and_then(|m| m.idle_report_mins))
            .unwrap_or(DEFAULT_IDLE_REPORT_MINS)
    }

    /// The `[budget]` settings with their defaults. It refuses an unknown mode,
    /// a `max_growth` or `classifier_timeout_secs` of 0.
    #[allow(dead_code)] // read by the override surfaces and enforcement that follow
    pub fn budget_policy(&self) -> Result<BudgetPolicy> {
        let b = &self.budget;
        let mode = match &b.mode {
            Some(m) => budget::Mode::parse(m).map_err(|e| anyhow!("[budget] mode: {e}"))?,
            None => budget::Mode::On,
        };
        if b.max_growth == Some(0) {
            bail!("[budget] max_growth = 0 allows nothing; give at least 1");
        }
        if b.classifier_timeout_secs == Some(0) {
            bail!("[budget] classifier_timeout_secs = 0 allows nothing; give at least 1");
        }
        Ok(BudgetPolicy {
            mode,
            max_grows: b.max_grows.unwrap_or(DEFAULT_MAX_GROWS),
            max_growth: b.max_growth.unwrap_or(3),
            classifier_model: b
                .classifier_model
                .clone()
                .unwrap_or_else(|| "haiku".to_string()),
            classifier_command: b.classifier_command.clone(),
            classifier_timeout_secs: b.classifier_timeout_secs.unwrap_or(90),
        })
    }

    /// The tree's keys, from `[tasks]` or else `[managers]`, with their
    /// defaults, checked where they are used rather
    /// than when config.toml is read, so a mistake there breaks only the
    /// tree. It refuses an unknown capability, a limit of 0 and a budget that
    /// does not parse. A default left unset is every capability but [`NAMED_ONLY`],
    /// held ones included.
    pub fn manager_policy(&self) -> Result<ManagerPolicy> {
        let m = self.managers.clone().unwrap_or_default();
        let t = &self.tasks;
        // Each key from `[tasks]`, else `[managers]`, named as where it was read.
        fn pick<T: Clone>(
            key: &'static str,
            old: &'static str,
            new: &Option<T>,
            was: &Option<T>,
        ) -> (String, Option<T>) {
            match (new, was) {
                (Some(v), _) => (format!("[tasks] {key}"), Some(v.clone())),
                (None, Some(v)) => (format!("[managers] {old}"), Some(v.clone())),
                (None, None) => (format!("[tasks] {key}"), None),
            }
        }
        let limit = |(key, value): (String, Option<u32>)| match value {
            Some(0) => bail!("{key} = 0 allows nothing; give at least 1"),
            other => Ok(other),
        };
        let mut held = HELD_FLOOR.to_vec();
        let (key, names) = pick("held", "held", &t.held, &m.held);
        for name in capabilities(&key, names.as_deref().unwrap_or_default())? {
            if !held.contains(&name) {
                held.push(name);
            }
        }
        let every = || {
            permissions::CAPABILITIES
                .iter()
                .map(|c| c.name)
                .filter(|name| !NAMED_ONLY.contains(name))
                .collect()
        };
        let default = |(key, names): (String, Option<Vec<String>>)| match names {
            Some(names) => capabilities(&key, &names),
            None => Ok(every()),
        };
        let worker_default = default(pick(
            "default_allow",
            "worker_default",
            &t.default_allow,
            &m.worker_default,
        ))?;
        let manager_default = default(("[managers] manager_default".into(), m.manager_default))?;
        let (key, budget) = pick(
            "default_budget",
            "default_budget",
            &t.default_budget,
            &m.default_budget,
        );
        let budget = budget.unwrap_or_else(|| DEFAULT_BUDGET.to_string());
        let default_budget = budget::parse_limits(&budget).map_err(|e| anyhow!("{key}: {e}"))?;
        Ok(ManagerPolicy {
            max_depth: limit(pick("max_depth", "max_depth", &t.max_depth, &m.max_depth))?,
            max_children: limit(pick(
                "max_children",
                "max_children",
                &t.max_children,
                &m.max_children,
            ))?
            .unwrap_or(DEFAULT_MAX_CHILDREN),
            max_live: limit(pick("max_live", "max_live", &t.max_live, &m.max_live))?
                .unwrap_or(DEFAULT_MAX_LIVE),
            default_budget,
            worker_default,
            manager_default,
            held,
        })
    }
}

/// `names` as capabilities, refusing one plete does not know.
fn capabilities(key: &str, names: &[String]) -> Result<Vec<&'static str>> {
    names
        .iter()
        .map(|name| match permissions::capability(name.trim()) {
            Some(c) => Ok(c.name),
            None => bail!("{key}: {name} is not a capability"),
        })
        .collect()
}

/// First non-blank candidate, in precedence order, else `default`.
fn first_set(candidates: impl IntoIterator<Item = Option<String>>, default: &str) -> String {
    candidates
        .into_iter()
        .flatten()
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// A variable that is not plete's own, read as it is.
fn plain_env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn env_non_empty(key: &str) -> Option<String> {
    crate::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// Split a configured command line into program + args, honouring simple quoting.
pub fn split_command(cmd: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;

    for c in cmd.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                has_token = true;
            }
            None if c.is_whitespace() => {
                if has_token || !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            None => current.push(c),
        }
    }
    if has_token || !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Directory name of the home under the old name.
pub const LEGACY_HOME_DIR: &str = ".jeet";
/// Directory name of the home under the new name.
pub const NEW_HOME_DIR: &str = ".plete";

/// Whether a default home holding only `~/.jeet` data is split: the index
/// stays there, and new item directories go to `~/.plete`. See
/// [`default_homes`].
const SPLIT_HOMES: bool = true;

/// The default homes under `user_home`: the index home, and the directory new
/// item directories (tasks, projects, reviews, clones) go to when that
/// differs from it.
///
/// Unsplit: `~/.jeet` alone. Split: an existing `~/.jeet` index (and none in
/// `~/.plete`) stays the index home with new items in `~/.plete`; anything
/// else is `~/.plete`.
pub fn default_homes(user_home: &Path) -> (PathBuf, Option<PathBuf>) {
    default_homes_with(SPLIT_HOMES, user_home)
}

fn default_homes_with(split: bool, user_home: &Path) -> (PathBuf, Option<PathBuf>) {
    let legacy = user_home.join(LEGACY_HOME_DIR);
    if !split {
        return (legacy, None);
    }
    let new = user_home.join(NEW_HOME_DIR);
    if index_path(&legacy).exists() && !index_path(&new).exists() {
        (legacy, Some(new))
    } else {
        (new, None)
    }
}

/// Both default homes under `user_home`, for checks that must treat either
/// as the user's own.
pub fn default_home_candidates(user_home: &Path) -> [PathBuf; 2] {
    [
        user_home.join(LEGACY_HOME_DIR),
        user_home.join(NEW_HOME_DIR),
    ]
}

/// `path` with symlinks resolved as far as it exists: the longest existing
/// ancestor is canonicalised and the rest appended. Nothing is created.
pub fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(canon) = at.canonicalize() {
            return rest.iter().rev().fold(canon, |p, name| p.join(name));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                at = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Pick the homes from the environment: `$PLETE_HOME`, then `$JEET_HOME`,
/// then the defaults. An explicit home is the only one, except that a
/// `$JEET_HOME` naming the default `~/.jeet` (as old sessions and launchd
/// jobs set it) with an index in it is still the default, so it stays split.
/// A parent that is split passes `$PLETE_NEW_HOME` with its home, which an
/// explicit home then keeps.
fn resolve_homes(
    plete_home: Option<PathBuf>,
    jeet_home: Option<PathBuf>,
    new_home: Option<PathBuf>,
    user_home: &Path,
) -> (PathBuf, Option<PathBuf>) {
    if let Some(home) = plete_home {
        return (home, new_home);
    }
    match jeet_home {
        Some(home) if new_home.is_some() => (home, new_home),
        Some(home)
            if canonicalize_lenient(&home)
                == canonicalize_lenient(&user_home.join(LEGACY_HOME_DIR))
                && index_path(&home).exists() =>
        {
            default_homes(user_home)
        }
        Some(home) => (home, None),
        None => default_homes(user_home),
    }
}

/// The index home, and where new item directories go if elsewhere.
pub fn plete_homes() -> Result<(PathBuf, Option<PathBuf>)> {
    let env_home = |name| std::env::var_os(name).map(PathBuf::from);
    let (plete, jeet) = (env_home("PLETE_HOME"), env_home("JEET_HOME"));
    let new_home = env_home(crate::env::NEW_HOME_VAR).filter(|_| plete.is_some() || jeet.is_some());
    let user_home = dirs::home_dir();
    if plete.is_some() || jeet.is_some() {
        if let (Some(exe), Some(real)) = (crate::db::dev_build(), crate::db::account_home()) {
            let allow = crate::env::var(crate::db::ALLOW_DEV_MIGRATE).unwrap_or_default();
            refuse_real_home(
                &exe,
                &real,
                &allow,
                &[
                    ("PLETE_HOME", plete.as_deref()),
                    ("JEET_HOME", jeet.as_deref()),
                    (crate::env::NEW_HOME_VAR, new_home.as_deref()),
                ],
            )?;
        }
        let user_home = user_home.unwrap_or_default();
        return Ok(resolve_homes(plete, jeet, new_home, &user_home));
    }
    let user_home = user_home.context("could not determine home directory")?;
    Ok(default_homes(&user_home))
}

/// Refuse, in a development build, an explicitly set home variable that
/// names the account's real `~/.jeet` or `~/.plete`: a run with a scratch
/// `PLETE_HOME` but `PLETE_NEW_HOME` at the real home would otherwise
/// create items there. `PLETE_ALLOW_DEV_MIGRATE` set to the directory lets
/// it through.
fn refuse_real_home(
    exe: &str,
    real: &Path,
    allow: &str,
    vars: &[(&str, Option<&Path>)],
) -> Result<()> {
    use crate::db::{same_file, ALLOW_DEV_MIGRATE};
    for (name, path) in vars {
        let Some(path) = path else { continue };
        let is_real = default_home_candidates(real)
            .iter()
            .any(|d| same_file(path, d));
        if is_real && (allow.is_empty() || !same_file(path, Path::new(allow))) {
            bail!(
                "this is a development build of plete ({exe}); {name}={} is the real home. \
                 Point it at a scratch directory (e.g. {name}=$(mktemp -d)), or set \
                 {ALLOW_DEV_MIGRATE}={} to use it anyway",
                path.display(),
                path.display()
            );
        }
    }
    Ok(())
}

pub fn plete_home() -> Result<PathBuf> {
    Ok(plete_homes()?.0)
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

pub fn index_path(home: &Path) -> PathBuf {
    home.join("index.db")
}

pub fn store_root(home: &Path) -> PathBuf {
    home.join("store")
}

/// Where task workspaces live, one directory per task.
pub fn tasks_root(home: &Path) -> PathBuf {
    home.join("tasks")
}

/// Project templates a task can be started from.
pub fn projects_root(home: &Path) -> PathBuf {
    home.join("projects")
}

/// The user's agent profiles ([`crate::profiles`]).
pub fn agents_root(home: &Path) -> PathBuf {
    home.join("agents")
}

/// The assistant's home: its AGENTS.md, worklog, todo, inbox and
/// `actions.log`.
pub fn assistant_dir(home: &Path) -> PathBuf {
    home.join("assistant")
}

/// The user's overrides of the templates plete writes into new homes:
/// `root/` laid out as the assistant's home is, and `worker/SKILL.md` for the
/// skill every task gets.
pub fn templates_dir(home: &Path) -> PathBuf {
    home.join("templates")
}

/// What `plete watch` remembers between polls.
pub fn watch_state_path(home: &Path) -> PathBuf {
    home.join("watch.json")
}

/// Where free-standing worktrees lived before tasks. Nothing new is made
/// here; `plete import` moves what is left into tasks.
pub fn worktrees_root(home: &Path) -> PathBuf {
    home.join("worktrees")
}

/// Where `plete exec --ephemeral` put its throwaway checkouts before tasks;
/// `plete import` moves any that survived into tasks.
pub fn ephemeral_root(home: &Path) -> PathBuf {
    home.join("ephemeral")
}

pub fn load_or_create(home: &Path) -> Result<Config> {
    std::fs::create_dir_all(home).context("create plete home")?;
    let path = config_path(home);
    if path.exists() {
        let text = std::fs::read_to_string(&path).context("read config")?;
        let config: Config = toml::from_str(&text).context("parse config")?;
        crate::notify::style::check(config.notify.emoji()).map_err(|e| anyhow!(e))?;
        Ok(config)
    } else {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).context("serialize config")?;
        std::fs::write(&path, text).context("write default config")?;
        Ok(config)
    }
}

pub fn expand_path(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dev_build_refuses_any_home_variable_at_the_real_home() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("acct");
        let scratch = tmp.path().join("scratch");
        std::fs::create_dir_all(real.join(".plete")).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        let real_new = real.join(".plete");
        let check = |allow: &str, new: &Path| {
            refuse_real_home(
                "dev",
                &real,
                allow,
                &[
                    ("PLETE_HOME", Some(&scratch)),
                    ("JEET_HOME", Some(&scratch)),
                    ("PLETE_NEW_HOME", Some(new)),
                ],
            )
        };
        let err = check("", &real_new).unwrap_err().to_string();
        assert!(err.contains("PLETE_NEW_HOME="), "{err}");
        assert!(check("", &scratch).is_ok());
        assert!(check(real_new.to_str().unwrap(), &real_new).is_ok());
        let err = refuse_real_home(
            "dev",
            &real,
            "",
            &[("JEET_HOME", Some(&real.join(".jeet")))],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("JEET_HOME="), "{err}");
    }

    #[test]
    fn other_programs_variables_are_not_prefixed() {
        std::env::set_var("CFGTEST_EDITOR", "ed");
        std::env::set_var("PLETE_CFGTEST_EDITOR", "wrong");
        assert_eq!(plain_env_non_empty("CFGTEST_EDITOR").as_deref(), Some("ed"));
        // Reached through `env_non_empty`, a name without the prefix is as is.
        assert_eq!(env_non_empty("CFGTEST_EDITOR").as_deref(), Some("ed"));
        std::env::remove_var("CFGTEST_EDITOR");
        std::env::remove_var("PLETE_CFGTEST_EDITOR");
    }

    #[test]
    fn default_homes_unsplit_is_the_legacy_home() {
        let u = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(u.path().join(".jeet")).unwrap();
        std::fs::write(u.path().join(".jeet/index.db"), "").unwrap();
        let (home, new) = default_homes_with(false, u.path());
        assert_eq!(home, u.path().join(".jeet"));
        assert_eq!(new, None);
    }

    #[test]
    fn default_homes_split() {
        let u = tempfile::tempdir().unwrap();
        let (jeet, plete) = (u.path().join(".jeet"), u.path().join(".plete"));
        // Nothing yet: a new install.
        assert_eq!(default_homes_with(true, u.path()), (plete.clone(), None));
        // An existing jeet index stays the index home.
        std::fs::create_dir_all(&jeet).unwrap();
        std::fs::write(jeet.join("index.db"), "").unwrap();
        assert_eq!(
            default_homes_with(true, u.path()),
            (jeet.clone(), Some(plete.clone()))
        );
        // Once plete has its own index, that wins.
        std::fs::create_dir_all(&plete).unwrap();
        std::fs::write(plete.join("index.db"), "").unwrap();
        assert_eq!(default_homes_with(true, u.path()), (plete, None));
    }

    #[test]
    fn a_split_parents_new_home_rides_with_an_explicit_home() {
        let u = tempfile::tempdir().unwrap();
        let (a, n) = (PathBuf::from("/x/a"), PathBuf::from("/x/n"));
        assert_eq!(
            resolve_homes(None, Some(a.clone()), Some(n.clone()), u.path()),
            (a.clone(), Some(n.clone()))
        );
        assert_eq!(
            resolve_homes(Some(a.clone()), None, Some(n.clone()), u.path()),
            (a, Some(n))
        );
    }

    #[test]
    fn canonicalising_leniently_keeps_what_does_not_exist() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().canonicalize().unwrap();
        #[cfg(unix)]
        {
            let link = d.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(canonicalize_lenient(&link.join("a/b")), real.join("a/b"));
        }
        assert_eq!(canonicalize_lenient(&real.join("x/y")), real.join("x/y"));
        assert!(!real.join("x").exists());
    }

    #[test]
    fn explicit_homes_win_in_order() {
        let u = tempfile::tempdir().unwrap();
        let (a, b) = (PathBuf::from("/x/a"), PathBuf::from("/x/b"));
        assert_eq!(
            resolve_homes(Some(a.clone()), Some(b.clone()), None, u.path()),
            (a, None)
        );
        assert_eq!(
            resolve_homes(None, Some(b.clone()), None, u.path()),
            (b, None)
        );
        assert_eq!(
            resolve_homes(None, None, None, u.path()),
            default_homes(u.path())
        );
    }

    use super::*;

    #[test]
    fn splits_commands_with_quotes() {
        assert_eq!(split_command("vim"), vec!["vim"]);
        assert_eq!(split_command("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_command("claude --append \"be brief\""),
            vec!["claude", "--append", "be brief"]
        );
        assert!(split_command("   ").is_empty());
    }

    #[test]
    fn precedence_prefers_the_first_set_candidate() {
        // Exercised directly so the test does not depend on the ambient
        // PLETE_EDITOR/VISUAL/EDITOR of whoever runs it.
        assert_eq!(
            first_set([None, Some("hx".into()), Some("vi".into()), None], "vim"),
            "hx"
        );
        assert_eq!(
            first_set([Some("code".into()), Some("hx".into()), None, None], "vim"),
            "code"
        );
        assert_eq!(
            first_set([None, Some("  ".into()), None, None], "vim"),
            "vim"
        );
        assert_eq!(first_set([None, None, None, None], "claude"), "claude");
    }

    #[test]
    fn config_round_trips_without_optional_fields() {
        let text = "scan_roots = [\"~/src\"]\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.scan_roots, vec!["~/src".to_string()]);
        assert!(config.editor.is_none());
        assert!(config.agent.is_none());
        // serialising again must not invent keys
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(!out.contains("editor"), "{out}");
        assert!(!out.contains("review"), "{out}");
        assert!(!out.contains("search"), "{out}");
        assert!(!out.contains("sync"), "{out}");
    }

    #[test]
    fn reads_the_harness_as_a_name_or_a_table() {
        let config: Config = toml::from_str("harness = \"claude-code\"\n").unwrap();
        assert_eq!(config.harness_name(), Some("claude-code"));
        assert_eq!(
            config.harness,
            Some(HarnessConfig::Name("claude-code".into()))
        );

        let text = "[harness]\nname = \"claude-code\"\ncommand = \"/opt/claude --verbose\"\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.harness_name(), Some("claude-code"));
        assert_eq!(
            config.harness,
            Some(HarnessConfig::Table {
                name: Some("claude-code".into()),
                command: Some("/opt/claude --verbose".into()),
                auto_trust: None,
                auto_trust_reviews: None,
                wake: None,
                wake_repair: None,
            })
        );
        let out = toml::to_string_pretty(&config).unwrap();
        assert_eq!(
            toml::from_str::<Config>(&out).unwrap().harness,
            config.harness
        );

        // A typo is an error, not a silently ignored key.
        assert!(toml::from_str::<Config>("[harness]\nnmae = \"x\"\n").is_err());
        assert!(Config::default().harness_name().is_none());
    }

    #[test]
    fn auto_trust_is_off_unless_asked_and_reviews_need_their_own_yes() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap().auto_trust();
        assert_eq!(Config::default().auto_trust(), (false, false));
        assert_eq!(read("harness = \"claude-code\"\n"), (false, false));
        assert_eq!(read("[harness]\nauto_trust = true\n"), (true, false));
        assert_eq!(
            read("[harness]\nauto_trust = true\nauto_trust_reviews = true\n"),
            (true, true)
        );
        // Reviews only ever on top of tasks.
        assert_eq!(
            read("[harness]\nauto_trust_reviews = true\n"),
            (false, false)
        );
    }

    #[test]
    fn the_wake_channel_is_on_unless_set_off() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap().wake();
        assert!(Config::default().wake());
        assert!(read("harness = \"claude-code\"\n"));
        assert!(read("[harness]\nname = \"claude-code\"\n"));
        assert!(read("[harness]\nwake = true\n"));
        assert!(!read("[harness]\nwake = false\n"));
    }

    #[test]
    fn wake_repair_is_auto_unless_set_off_or_the_wake_channel_is() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap().wake_repair();
        assert!(Config::default().wake_repair());
        assert!(read("harness = \"claude-code\"\n"));
        assert!(read("[harness]\nwake_repair = \"auto\"\n"));
        assert!(!read("[harness]\nwake_repair = \"off\"\n"));
        assert!(!read("[harness]\nwake = false\n"));
        assert!(!read("[harness]\nwake = false\nwake_repair = \"auto\"\n"));
        // Another value is an error, as an unknown key is.
        assert!(toml::from_str::<Config>("[harness]\nwake_repair = \"on\"\n").is_err());
    }

    #[test]
    fn quiet_rendering_is_for_the_assistant_and_managers_unless_set_full() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap();
        let assistant = |c: &Config| c.quiet_for(Role::Assistant);
        let managers = |c: &Config| c.quiet_for(Role::Planner);
        assert!(assistant(&Config::default()) && managers(&Config::default()));
        let digest = read("[messages]\ndigest_mins = 5\n");
        assert!(assistant(&digest) && managers(&digest));
        let both = read("[messages]\nrender = { assistant = \"quiet\", managers = \"quiet\" }\n");
        assert!(assistant(&both) && managers(&both));
        // Each level has its own key.
        let full = read("[messages]\nrender = { assistant = \"full\" }\n");
        assert!(!assistant(&full) && managers(&full));
        let managers_full = read("[messages]\nrender = { managers = \"full\" }\n");
        assert!(assistant(&managers_full) && !managers(&managers_full));
        // Work tasks are never quiet.
        for config in [Config::default(), full, managers_full] {
            assert!(!config.quiet_for(Role::Work));
        }
        for bad in [
            "render = { assistant = \"loud\" }",
            "render = { orchestrator = \"full\" }",
            "render = { front = \"full\" }",
            "render = { manager = \"full\" }",
            "extra = 1",
        ] {
            assert!(
                toml::from_str::<Config>(&format!("[messages]\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_digest_is_held_fifteen_minutes_unless_set() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap().digest_secs();
        assert_eq!(Config::default().digest_secs(), 900);
        assert_eq!(read("[messages]\ndigest_mins = 2\n"), 120);
        assert_eq!(read("[messages]\ndigest_mins = 0\n"), 0);
        assert!(toml::from_str::<Config>("[messages]\ndigest_mins = \"x\"\n").is_err());
    }

    #[test]
    fn asks_are_reasked_at_fifteen_minutes_and_escalated_at_sixty_unless_off() {
        let read = |text: &str| toml::from_str::<Config>(text).unwrap();
        let default = Config::default();
        assert_eq!(default.reask_secs(), Some(900));
        assert_eq!(default.escalate_secs(), Some(3600));
        let set = read("[messages]\nreask_mins = 5\nescalate_mins = 0\n");
        assert_eq!(set.reask_secs(), Some(300));
        assert_eq!(set.escalate_secs(), None);
        assert_eq!(read("[messages]\nreask_mins = 0\n").reask_secs(), None);
    }

    #[test]
    fn reads_the_sync_interval() {
        let config: Config = toml::from_str("sync_interval_secs = 0\n").unwrap();
        assert_eq!(config.sync_interval_secs, Some(0));
        assert!(Config::default().sync_interval_secs.is_none());
    }

    #[test]
    fn reads_the_review_section() {
        let text =
            "scan_roots = []\n[review]\ncommand = \"claude -p '/review {pr}'\"\nnotify = false\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.review.command(), Some("claude -p '/review {pr}'"));
        assert!(!config.review.notify());
        assert!(Config::default().review.command().is_none());
        assert!(Config::default().review.notify());
        assert_eq!(Config::default().review.prompt(), DEFAULT_REVIEW_PROMPT);
        let config: Config = toml::from_str("[review]\nprompt = \"Review {pr}\"\n").unwrap();
        assert_eq!(config.review.prompt(), "Review {pr}");
    }

    #[test]
    fn reads_the_search_section() {
        let text = "[search]\nexclude = [\"~/notes/private\", \"/srv/docs\"]\nexclude_repos = [\"acme/api\"]\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.search.excluded_repos(), ["acme/api".to_string()]);
        let paths = config.search.excluded_paths();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[1], PathBuf::from("/srv/docs"));
        assert!(Config::default().search.excluded_paths().is_empty());
        assert!(Config::default().search.excluded_repos().is_empty());
        // Round trip: every key written back.
        let out = toml::to_string_pretty(&config).unwrap();
        let back = toml::from_str::<Config>(&out).unwrap().search;
        assert_eq!(back.exclude, config.search.exclude);
        assert_eq!(back.exclude_repos, config.search.exclude_repos);
    }

    #[test]
    fn reads_the_notify_section() {
        let config: Config = toml::from_str("[notify]\nterminal = \"wezterm start --\"\n").unwrap();
        assert_eq!(config.notify.terminal.as_deref(), Some("wezterm start --"));
        assert_eq!(Config::default().notify.terminal, None);
        // Unset, it is not written out.
        let written = toml::to_string(&Config::default()).unwrap();
        assert!(!written.contains("[notify]"), "{written}");
    }

    #[test]
    fn reads_the_notify_emoji_table() {
        assert!(Config::default().notify.emoji().is_empty());
        let config: Config =
            toml::from_str("[notify.emoji]\nquestion = \"🤔\"\ndone = \"\"\n").unwrap();
        let emoji = config.notify.emoji();
        assert_eq!(emoji["question"], "🤔");
        assert_eq!(emoji["done"], "");
        assert!(crate::notify::check(&config.notify).is_ok());
        let again: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(again.notify.emoji(), emoji);
        // A key that names no kind is refused, naming it and the valid ones.
        let bad: Config = toml::from_str("[notify.emoji]\nbogus = \"x\"\n").unwrap();
        let err = crate::notify::check(&bad.notify).unwrap_err().to_string();
        assert!(err.contains("bogus") && err.contains("question"), "{err}");
    }

    #[test]
    fn loading_a_config_with_an_unknown_emoji_key_fails() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(config_path(home.path()), "[notify.emoji]\nbogus = \"x\"\n").unwrap();
        let err = format!("{:#}", load_or_create(home.path()).unwrap_err());
        assert!(err.contains("bogus"), "{err}");
    }

    #[test]
    fn reads_the_core_event_keys() {
        let notify = Config::default().notify;
        assert!(notify.events());
        assert_eq!(notify.stuck_blocked_mins(), 30);
        assert_eq!(notify.stuck_ci_failures(), 2);
        let config: Config = toml::from_str(
            "[notify]\nevents = false\nstuck_blocked_mins = 5\nstuck_ci_failures = 0\n",
        )
        .unwrap();
        assert!(!config.notify.events());
        assert_eq!(config.notify.stuck_blocked_mins(), 5);
        assert_eq!(config.notify.stuck_ci_failures(), 1);
    }

    fn review_policy_of(text: &str) -> Result<ReviewPolicy> {
        toml::from_str::<Config>(&format!("[review]\n{text}\n"))
            .unwrap()
            .review
            .policy()
    }

    #[test]
    fn review_policy_fills_in_its_defaults() {
        assert_eq!(
            Config::default().review.policy().unwrap(),
            ReviewPolicy {
                max_live: 2,
                budget: Limits {
                    secs: Some(3600),
                    turns: Some(20)
                },
            }
        );
        let text = "max_live = 4\ntime = \"30m\"\nturns = 50";
        assert_eq!(
            review_policy_of(text).unwrap(),
            ReviewPolicy {
                max_live: 4,
                budget: Limits {
                    secs: Some(1800),
                    turns: Some(50)
                },
            }
        );
        // Round trip: every key written back.
        let config: Config = toml::from_str(&format!("[review]\n{text}\n")).unwrap();
        let out = toml::to_string_pretty(&config).unwrap();
        let back = toml::from_str::<Config>(&out).unwrap().review;
        assert_eq!(back.policy().unwrap(), config.review.policy().unwrap());
    }

    #[test]
    fn review_policy_refuses_what_it_cannot_honour() {
        let refused = |text: &str, says: &str| {
            let err = review_policy_of(text).unwrap_err().to_string();
            assert!(err.contains(says), "{text}: {err}");
        };
        refused("max_live = 0", "[review] max_live = 0 allows nothing");
        refused("turns = 0", "[review] turns = 0 allows nothing");
        refused("time = \"0m\"", "[review] time: 0m: a budget of 0");
        refused("time = \"20turns\"", "is turns");
        refused("time = \"soon\"", "[review] time: soon: not a budget");
        // A mistake there does not stop config.toml from loading, and one
        // in `time` or `turns` does not hold back what waits on `max_live`.
        assert!(toml::from_str::<Config>("[review]\nmax_live = 0\n").is_ok());
        let config: Config = toml::from_str("[review]\ntime = \"soon\"\nturns = 0\n").unwrap();
        assert_eq!(config.review.max_live().unwrap(), 2);
    }

    #[test]
    fn the_assistant_deny_list_round_trips_and_wins_over_the_default_and_allow() {
        let config: Config =
            toml::from_str("[assistant]\nallow = [\"task.create\"]\ndeny = [\"issue.create\"]\n")
                .unwrap();
        assert_eq!(config.assistant.deny, ["issue.create"]);
        let mut held = config.assistant.effective_allow();
        held.sort();
        assert!(held.iter().any(|h| h == "task.create"));
        assert!(!held.iter().any(|h| h == "issue.create"));
        let again: Config = toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!(again.assistant.deny, ["issue.create"]);
        // Nothing denied: the default is added once, after what is listed.
        let c = AssistantConfig {
            allow: vec!["task.create".into()],
            ..AssistantConfig::default()
        };
        assert_eq!(
            c.effective_allow(),
            ["task.create"]
                .into_iter()
                .chain(
                    ASSISTANT_DEFAULT_ON
                        .iter()
                        .copied()
                        .filter(|c| *c != "task.create")
                )
                .collect::<Vec<_>>()
        );
        let c = AssistantConfig {
            allow: vec!["issue.create".into()],
            ..AssistantConfig::default()
        };
        assert_eq!(c.effective_allow()[0], "issue.create");
        assert_eq!(c.effective_allow().len(), ASSISTANT_DEFAULT_ON.len());
        // Empty deny is not written.
        assert!(!toml::to_string(&Config::default())
            .unwrap()
            .contains("deny"));
        // A bad name is refused where the config is checked.
        let err = crate::setup::check_config("[assistant]\ndeny = [\"nope\"]\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("[assistant] deny:") && err.contains("nope"),
            "{err}"
        );
    }

    #[test]
    fn reads_the_assistant_section() {
        let text = "[assistant]\nallow = [\"task.create\", \"task.send\"]\nnotify = false\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.assistant.allow, ["task.create", "task.send"]);
        assert!(!config.assistant.notify());
        // Nothing is allowed until the user says so.
        assert!(Config::default().assistant.allow.is_empty());
        assert!(Config::default().assistant.notify());
        let out = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!out.contains("assistant"), "{out}");
    }

    #[test]
    fn reads_the_managers_section() {
        let config: Config = toml::from_str("[managers]\nidle_report_mins = 5\n").unwrap();
        assert_eq!(config.idle_report_mins(), 5);
        assert_eq!(
            Config::default().idle_report_mins(),
            DEFAULT_IDLE_REPORT_MINS
        );
        assert_eq!(DEFAULT_IDLE_REPORT_MINS, 10);
        let out = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!out.contains("managers"), "{out}");
        // A `placement` key left from an earlier design is ignored: managers
        // run locally, and there is nothing to choose.
        let config: Config =
            toml::from_str("[managers]\nplacement = \"cloud\"\nidle_report_mins = 5\n").unwrap();
        assert_eq!(config.idle_report_mins(), 5);
        assert!(config.manager_policy().is_ok());
        // A `[managers]` present but empty writes nothing back.
        let config: Config = toml::from_str("[managers]\n").unwrap();
        assert!(config.managers.is_some());
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(!out.contains("managers"), "{out}");
    }

    #[test]
    fn permissions_default_to_pushing_branches_and_refuse_what_they_do_not_know() {
        let config = Config::default();
        assert_eq!(config.permissions.push(), PushPolicy::Branches);
        assert!(config.permissions.classifier_context());
        let ask: Config =
            toml::from_str("[permissions]\npush = \"ask\"\nclassifier_context = false\n").unwrap();
        assert_eq!(ask.permissions.push(), PushPolicy::Ask);
        assert!(!ask.permissions.classifier_context());
        assert!(!config.permissions.guards());
        assert!(!config.review.read_only());
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(
            !out.contains("permissions") && !out.contains("read_only"),
            "{out}"
        );
        let config: Config = toml::from_str(
            "[permissions]\npush = \"branches\"\nclassifier_context = true\nguards = true\n\
             [permissions.task]\nallow = [\"Bash(gh pr view:*)\"]\n\
             [permissions.review]\ndeny = [\"Bash(git push:*)\"]\n\
             [review]\nread_only = true\n",
        )
        .unwrap();
        assert_eq!(config.permissions.push(), PushPolicy::Branches);
        assert!(config.permissions.classifier_context());
        assert!(config.permissions.guards());
        assert!(config.review.read_only());
        assert_eq!(config.permissions.review.deny, ["Bash(git push:*)"]);
        assert_eq!(config.permissions.task.allow, ["Bash(gh pr view:*)"]);
        assert!(config.permissions.manager.allow.is_empty());
        let back: Config = toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!(back.permissions, config.permissions);
        for bad in [
            "[permissions]\npush = \"always\"\n",
            "[permissions]\nforce = true\n",
            "[permissions.review]\nalow = []\n",
            "[permissions.task]\nalow = []\n",
        ] {
            assert!(toml::from_str::<Config>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tasks_pr_and_models_parse_and_refuse_what_they_do_not_know() {
        let config = Config::default();
        assert_eq!(config.tasks.pr, None);
        assert_eq!(config.models.for_role(Role::Work), None);
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(
            !out.contains("[tasks]") && !out.contains("[models]"),
            "{out}"
        );
        let config: Config = toml::from_str(
            "[tasks]\npr = \"ask\"\n\
             [models]\nassistant = \"opus\"\nmanager = \"sonnet\"\ntask = \" haiku \"\nreview = \"\"\n",
        )
        .unwrap();
        assert_eq!(config.tasks.pr, Some(PrMode::Ask));
        assert_eq!(config.models.for_role(Role::Assistant), Some("opus"));
        assert_eq!(config.models.for_role(Role::Planner), Some("sonnet"));
        assert_eq!(config.models.for_role(Role::Work), Some("haiku"));
        // Blank is unset.
        assert_eq!(config.models.review(), None);
        let back: Config = toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!((back.tasks, back.models), (config.tasks, config.models));
        for bad in [
            "[tasks]\npr = \"ready\"\n",
            "[tasks]\nprs = \"auto\"\n",
            "[models]\nworker = \"opus\"\n",
        ] {
            assert!(toml::from_str::<Config>(bad).is_err(), "{bad}");
        }
        for mode in [PrMode::Auto, PrMode::Draft, PrMode::Ask] {
            assert_eq!(PrMode::parse(mode.as_str()), Some(mode));
        }
    }

    fn policy_of(text: &str) -> Result<ManagerPolicy> {
        toml::from_str::<Config>(&format!("[managers]\n{text}\n"))
            .unwrap()
            .manager_policy()
    }

    fn every() -> Vec<&'static str> {
        permissions::CAPABILITIES.iter().map(|c| c.name).collect()
    }

    fn defaults() -> Vec<&'static str> {
        every()
            .into_iter()
            .filter(|c| !NAMED_ONLY.contains(c))
            .collect()
    }

    #[test]
    fn no_default_grant_holds_assistant_interrupt() {
        let policy = Config::default().manager_policy().unwrap();
        assert!(!policy.worker_default.contains(&"assistant.interrupt"));
        assert!(!policy.manager_default.contains(&"assistant.interrupt"));
        // Named by the user, it is given.
        let policy = toml::from_str::<Config>(
            "[managers]\nworker_default = [\"worktree.add\", \"assistant.interrupt\"]\n",
        )
        .unwrap()
        .manager_policy()
        .unwrap();
        assert!(policy.worker_default.contains(&"assistant.interrupt"));
    }

    #[test]
    fn manager_policy_fills_in_its_defaults() {
        let policy = Config::default().manager_policy().unwrap();
        assert_eq!(
            policy,
            ManagerPolicy {
                max_depth: None,
                max_children: 6,
                max_live: 8,
                default_budget: Limits {
                    secs: Some(4 * 3600),
                    turns: None
                },
                worker_default: defaults(),
                manager_default: defaults(),
                held: HELD_FLOOR.to_vec(),
            }
        );

        let text = "max_depth = 2\nmax_children = 3\nmax_live = 4\n\
                    default_budget = \"2h,40turns\"\nworker_default = []\n\
                    manager_default = [\"task.create\", \"worktree.add\"]\n\
                    held = [\"task.archive\", \"pr.merge\"]";
        let policy = policy_of(text).unwrap();
        assert_eq!(
            (policy.max_depth, policy.max_children, policy.max_live),
            (Some(2), 3, 4)
        );
        assert_eq!(
            policy.default_budget,
            Limits {
                secs: Some(7200),
                turns: Some(40)
            }
        );
        assert!(policy.worker_default.is_empty());
        assert_eq!(policy.manager_default, ["task.create", "worktree.add"]);
        // The floor stays, whatever `held` says, and nothing is listed twice.
        assert_eq!(
            policy.held,
            [
                "pr.merge",
                "pr.comment",
                "pr.review",
                "task.delete",
                "task.archive"
            ]
        );

        // Held capabilities are in the default grant, and a user default
        // may name one.
        let policy = policy_of("held = [\"worktree.add\"]").unwrap();
        assert_eq!(policy.worker_default, defaults());
        assert!(policy.held.contains(&"worktree.add"));
        let policy =
            policy_of("worker_default = [\"pr.merge\"]\nmanager_default = [\"task.delete\"]")
                .unwrap();
        assert_eq!(policy.worker_default, ["pr.merge"]);
        assert_eq!(policy.manager_default, ["task.delete"]);

        // Round trip: every key written back.
        let config: Config = toml::from_str(&format!("[managers]\n{text}\n")).unwrap();
        let out = toml::to_string_pretty(&config).unwrap();
        assert_eq!(
            toml::from_str::<Config>(&out).unwrap().managers,
            config.managers
        );
    }

    /// `[tasks]` holds the tree's keys now; `[managers]` is read for each
    /// key `[tasks]` leaves unset, under its old name for the default grant,
    /// and an error names where the key was read.
    #[test]
    fn the_tree_keys_come_from_tasks_then_managers() {
        let config: Config = toml::from_str(
            "[tasks]\nmax_live = 3\ndefault_allow = [\"worktree.add\"]\n\
             [managers]\nmax_live = 20\nmax_children = 2\nworker_default = [\"task.create\"]\n",
        )
        .unwrap();
        let policy = config.manager_policy().unwrap();
        assert_eq!((policy.max_live, policy.max_children), (3, 2));
        assert_eq!(policy.worker_default, ["worktree.add"]);
        let config: Config = toml::from_str("[managers]\nmax_live = 20\n").unwrap();
        assert_eq!(config.manager_policy().unwrap().max_live, 20);
        let config: Config = toml::from_str("[tasks]\nidle_report_mins = 7\n").unwrap();
        assert_eq!(config.idle_report_mins(), 7);
        let err = |text: &str| {
            toml::from_str::<Config>(text)
                .unwrap()
                .manager_policy()
                .unwrap_err()
                .to_string()
        };
        assert!(err("[tasks]\nmax_depth = 0\n").contains("[tasks] max_depth = 0"));
        assert!(err("[managers]\nmax_live = 0\n").contains("[managers] max_live = 0"));
        assert!(err("[tasks]\ndefault_allow = [\"nope\"]\n")
            .contains("[tasks] default_allow: nope is not"));
        // A project's `[tasks]` takes no tree key.
        assert!(toml::from_str::<TasksConfig>("max_live = 3\n").is_err());
    }

    #[test]
    fn manager_policy_refuses_what_it_cannot_honour() {
        let refused = |text: &str, says: &str| {
            let err = policy_of(text).unwrap_err().to_string();
            assert!(err.contains(says), "{text}: {err}");
        };
        // An unknown capability, in each list.
        refused(
            "worker_default = [\"task.fly\"]",
            "worker_default: task.fly is not",
        );
        refused(
            "manager_default = [\"nope\"]",
            "manager_default: nope is not",
        );
        refused("held = [\"nope\"]", "held: nope is not");
        // A limit of 0.
        for key in ["max_depth", "max_children", "max_live"] {
            refused(&format!("{key} = 0"), &format!("{key} = 0 allows nothing"));
        }
        // A budget that does not parse, costs money, is 0 or repeats a unit.
        refused("default_budget = \"4\"", "default_budget");
        refused("default_budget = \"$5\"", "#26");
        refused("default_budget = \"0h\"", "default_budget");
        refused("default_budget = \"1h,30m\"", "time twice");
        refused("default_budget = \"\"", "default_budget");
        // A mistake there does not stop config.toml from loading.
        assert!(toml::from_str::<Config>("[managers]\nmax_live = 0\n").is_ok());
    }

    #[test]
    fn budget_policy_defaults_and_refuses_naming_the_key() {
        let of = |text: &str| toml::from_str::<Config>(text).unwrap().budget_policy();
        let policy = Config::default().budget_policy().unwrap();
        assert_eq!(
            policy,
            BudgetPolicy {
                mode: budget::Mode::On,
                max_grows: 3,
                max_growth: 3,
                classifier_model: "haiku".into(),
                classifier_command: None,
                classifier_timeout_secs: 90,
            }
        );
        assert_eq!(of("[budget]\n").unwrap(), policy);
        let policy = of("[budget]\nmode = \"auto\"\nmax_grows = 0\nmax_growth = 2\n\
                         classifier_model = \"m\"\nclassifier_command = \"c {model}\"\n\
                         classifier_timeout_secs = 5\n")
        .unwrap();
        assert_eq!(policy.mode, budget::Mode::Auto);
        assert_eq!((policy.max_grows, policy.max_growth), (0, 2));
        assert_eq!(policy.classifier_command.as_deref(), Some("c {model}"));
        assert_eq!(policy.classifier_timeout_secs, 5);
        for (text, says) in [
            (
                "mode = \"sometimes\"",
                "[budget] mode: \"sometimes\" is not one of on, off, auto",
            ),
            ("max_growth = 0", "[budget] max_growth"),
            (
                "classifier_timeout_secs = 0",
                "[budget] classifier_timeout_secs",
            ),
        ] {
            let err = of(&format!("[budget]\n{text}\n")).unwrap_err().to_string();
            assert!(err.contains(says), "{text}: {err}");
        }
    }

    #[test]
    fn a_bad_budget_mode_does_not_stop_the_config_loading() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[budget]\nmode = \"sometimes\"\n",
        )
        .unwrap();
        let config = load_or_create(dir.path()).unwrap();
        assert_eq!(config.budget.mode.as_deref(), Some("sometimes"));
        let err = config.budget_policy().unwrap_err().to_string();
        assert!(err.contains("[budget] mode"), "{err}");
    }

    #[test]
    fn an_empty_budget_table_writes_nothing_back() {
        let config: Config = toml::from_str("[budget]\n").unwrap();
        assert_eq!(config.budget, BudgetConfig::default());
        assert!(!toml::to_string(&config).unwrap().contains("[budget]"));
        assert!(!toml::to_string(&Config::default())
            .unwrap()
            .contains("[budget]"));
    }

    #[test]
    fn reads_the_watch_section_and_rules() {
        let text = r#"
[watch]
repos = ["acme/*", "me/plete"]
projects = [{ owner = "acme", number = 3 }]
interval_secs = 60

[[assistant.rules]]
on = ["review_requested"]
repos = ["acme/*"]
action = "assistant"

[[assistant.rules]]
on = ["ci_failed"]
action = "task"
"#;
        let config: Config = toml::from_str(text).unwrap();
        let watch = config.watch.unwrap();
        assert_eq!(watch.repos, ["acme/*", "me/plete"]);
        assert_eq!(
            watch.projects,
            [ProjectRef {
                owner: "acme".into(),
                number: 3
            }]
        );
        assert_eq!(watch.interval_secs(), 60);
        // Notifications default to a minute, the tick to the smaller.
        assert_eq!(watch.notifications_interval_secs(), 60);
        assert_eq!(watch.tick_secs(), 60);
        let rules = &config.assistant.rules;
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].on, [EventKind::ReviewRequested]);
        assert_eq!(rules[0].action, RuleAction::Assistant);
        assert!(rules[1].repos.is_empty());
        assert_eq!(rules[1].action, RuleAction::Task);

        // An empty `[watch]` turns watching on with the defaults; none at
        // all leaves it off.
        let config: Config = toml::from_str("[watch]\n").unwrap();
        assert_eq!(
            config.watch.unwrap().interval_secs(),
            DEFAULT_WATCH_INTERVAL_SECS
        );
        assert!(Config::default().watch.is_none());
        // A kind or an action plete does not know is an error, not ignored.
        let bad = "[[assistant.rules]]\non = [\"reviewed\"]\naction = \"notify\"\n";
        assert!(toml::from_str::<Config>(bad).is_err());
        let bad = "[[assistant.rules]]\naction = \"merge\"\n";
        assert!(toml::from_str::<Config>(bad).is_err());
    }

    #[test]
    fn the_watch_tick_is_the_smaller_interval() {
        let watch = |text: &str| toml::from_str::<WatchConfig>(text).unwrap();
        let w = WatchConfig::default();
        assert_eq!((w.notifications_interval_secs(), w.tick_secs()), (60, 60));
        let w = watch("interval_secs = 300\nnotifications_interval_secs = 90\n");
        assert_eq!((w.notifications_interval_secs(), w.tick_secs()), (90, 90));
        // 0 is no faster than `interval_secs`: today's behaviour.
        let w = watch("interval_secs = 120\nnotifications_interval_secs = 0\n");
        assert_eq!((w.notifications_interval_secs(), w.tick_secs()), (120, 120));
        // Slower than the rest: the rest sets the tick.
        let w = watch("interval_secs = 120\nnotifications_interval_secs = 600\n");
        assert_eq!(w.tick_secs(), 120);
        // No polling at all.
        let w = watch("interval_secs = 0\n");
        assert_eq!(w.tick_secs(), 0);
    }

    #[test]
    fn a_rule_may_name_a_manager_by_slug() {
        let text = "[[assistant.rules]]\non = [\"ci_failed\"]\naction = \"manager:backend\"\n";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(
            config.assistant.rules[0].action,
            RuleAction::Slug("backend".into())
        );
        // `manager:` is an alias: written back as `task:`.
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(out.contains("action = \"task:backend\""), "{out}");
        let again: Config = toml::from_str(&out).unwrap();
        assert_eq!(again.assistant.rules, config.assistant.rules);
        for action in ["assistant", "task", "review", "notify"] {
            assert_eq!(RuleAction::parse(action).unwrap().to_string(), action);
        }

        // A manager with no slug is an error, as is an action plete does
        // not know.
        for bad in [
            "manager:",
            "manager: ",
            "task:",
            "task: ",
            "manager",
            "Manager:api",
            "Task:x",
            "bogus",
        ] {
            let text = format!("[[assistant.rules]]\naction = \"{bad}\"\n");
            assert!(toml::from_str::<Config>(&text).is_err(), "{bad}");
        }
        let err = RuleAction::parse("manager: ").unwrap_err();
        assert!(
            format!("{err:#}").contains("names no task: write manager:<slug>"),
            "{err:#}"
        );
        let err = RuleAction::parse("task:").unwrap_err();
        assert!(
            format!("{err:#}").contains("names no task: write task:<slug>"),
            "{err:#}"
        );
    }

    #[test]
    fn a_wake_interval_has_a_unit_and_a_floor() {
        for (text, secs) in [
            ("90s", 90),
            ("15m", 900),
            ("2h", 7200),
            ("1d", 86400),
            (" 1m ", 60),
        ] {
            assert_eq!(parse_wake(text).unwrap(), Some(secs), "{text}");
        }
        assert_eq!(parse_wake("off").unwrap(), None);
        for bad in [
            "", "m", "15", "0m", "-5m", "1.5h", "15 m", "15x", "30s", "59s",
        ] {
            assert!(parse_wake(bad).is_err(), "{bad}");
        }
        assert!(format!("{:#}", parse_wake("30s").unwrap_err()).contains("the least is 1m"));

        let mut config = Config::default();
        assert_eq!(config.min_wake_secs().unwrap(), 60);
        assert_eq!(config.wake_secs("1m").unwrap(), Some(60));
        // A user may raise the floor, never lower it.
        config.tasks.min_wake = Some("10m".into());
        assert_eq!(config.min_wake_secs().unwrap(), 600);
        assert_eq!(config.wake_secs("10m").unwrap(), Some(600));
        let e = config.wake_secs("5m").unwrap_err();
        assert!(
            format!("{e:#}").contains("`[tasks] min_wake` is 10m"),
            "{e:#}"
        );
        assert_eq!(config.wake_secs("off").unwrap(), None);
        config.tasks.min_wake = Some("10s".into());
        assert_eq!(config.min_wake_secs().unwrap(), 60);
        config.tasks.min_wake = Some("soon".into());
        assert!(config.min_wake_secs().is_err());
        let parsed: Config = toml::from_str("[tasks]\nmin_wake = \"5m\"\n").unwrap();
        assert_eq!(parsed.min_wake_secs().unwrap(), 300);
    }

    #[test]
    fn a_rule_action_has_three_spellings_for_a_task() {
        let text = r#"
[[assistant.rules]]
action = { task = "x" }
[[assistant.rules]]
action = "task:x"
[[assistant.rules]]
action = "manager:x"
[[assistant.rules]]
action = { manager = "x" }
[[assistant.rules]]
action = "task"
"#;
        let config: Config = toml::from_str(text).unwrap();
        let actions: Vec<_> = config
            .assistant
            .rules
            .iter()
            .map(|r| r.action.clone())
            .collect();
        for action in &actions[..4] {
            assert_eq!(action, &RuleAction::Slug("x".into()));
        }
        assert_eq!(actions[4], RuleAction::Task);

        for bad in [
            "action = { task = \"\" }",
            "action = { task = \"a\", manager = \"b\" }",
            "action = { foo = \"x\" }",
            "action = {}",
        ] {
            let text = format!("[[assistant.rules]]\n{bad}\n");
            assert!(toml::from_str::<Config>(&text).is_err(), "{bad}");
        }

        // The old non-slug actions round-trip untouched.
        let text = "[[assistant.rules]]\nrepos = [\"a/b\"]\naction = \"review\"\n";
        let config: Config = toml::from_str(text).unwrap();
        let out = toml::to_string_pretty(&config).unwrap();
        assert!(
            out.contains("action = \"review\"") && !out.contains("authors"),
            "{out}"
        );
    }

    #[test]
    fn a_rule_may_filter_on_authors_and_reasons() {
        let text = r#"
[[assistant.rules]]
on = ["review_requested"]
authors = ["dependabot[bot]"]
reasons = ["review_requested"]
action = { task = "pr-reviewer" }
"#;
        let config: Config = toml::from_str(text).unwrap();
        let rule = &config.assistant.rules[0];
        assert_eq!(rule.authors, ["dependabot[bot]"]);
        assert_eq!(rule.reasons, ["review_requested"]);
        let out = toml::to_string_pretty(&config).unwrap();
        let again: Config = toml::from_str(&out).unwrap();
        assert_eq!(again.assistant.rules, config.assistant.rules);
    }
}
