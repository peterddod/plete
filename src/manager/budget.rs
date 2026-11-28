//! What a node may spend: busy time and turns. A budget is written as parts,
//! `4h`, `30m` or `20turns`, joined by commas (`1h,20turns`); a change to one
//! is `+` or `=` before them (`+1h`, `=2h,40turns`). Cost budgets wait on
//! #26.

use anyhow::{bail, Context, Result};

use crate::context::App;
use crate::db::reviews::ReviewRecord;
use crate::db::tasks::{BudgetRow, Net, RunState, TaskRecord};
use crate::link::Link;
use crate::messages::{Inbox, Sender};
use crate::notify::scope;
use crate::permissions::Caller;
use crate::reports::{self, StatusEvent};
use crate::review;
use crate::tasks;

/// A node's caps; `None` is no cap on that unit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub secs: Option<i64>,
    pub turns: Option<i64>,
}

/// One part of a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPart {
    Secs(i64),
    Turns(i64),
}

/// A change to a budget: raise each unit given by so much, or set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Add(Limits),
    Set(Limits),
}

/// How a node's budget is enforced: `on` as always, `off` inert, `auto`
/// asking a classifier at a crossing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    On,
    Off,
    Auto,
}

impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s {
            "on" => Ok(Mode::On),
            "off" => Ok(Mode::Off),
            "auto" => Ok(Mode::Auto),
            other => Err(format!("{other:?} is not one of on, off, auto")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::On => "on",
            Mode::Off => "off",
            Mode::Auto => "auto",
        }
    }
}

/// Where an effective mode comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `[budget] mode`, or `on` when unset.
    Global,
    /// The override of the task with this slug.
    Task(String),
}

/// `task`'s budget mode: its own override, else the nearest ancestor's, else
/// `[budget] mode`, else `on`. An unknown value, stored or configured, is an
/// error naming where it is.
pub fn effective_mode(app: &App, task: &TaskRecord) -> Result<(Mode, Source)> {
    let mut chain = vec![task.clone()];
    chain.extend(app.db.ancestors(&task.id)?);
    for node in chain {
        let Some(value) = app.db.budget(&node.id)?.and_then(|row| row.mode) else {
            continue;
        };
        return match Mode::parse(&value) {
            Ok(mode) => Ok((mode, Source::Task(node.slug))),
            Err(e) => bail!("budget mode of {}: {e}", node.slug),
        };
    }
    Ok((app.config.budget_policy()?.mode, Source::Global))
}

const FORMS: &str = "hours (4h), minutes (30m) or turns (20turns)";

/// One part: `<n>h`, `<n>m` or `<n>turns`, with `n` at least 1. A `$`
/// amount is refused: cost budgets wait on #26.
pub fn parse_part(s: &str) -> Result<BudgetPart, String> {
    let s = s.trim();
    if s.contains('$') {
        return Err(format!("{s}: cost budgets wait on #26; give {FORMS}"));
    }
    let (digits, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let per = match unit {
        "h" => 3600,
        "m" => 60,
        "turns" => 1,
        _ => return Err(format!("{s}: not a budget; give {FORMS}")),
    };
    let n: i64 = match digits.parse() {
        Ok(n) => n,
        Err(_) => return Err(format!("{s}: not a budget; give {FORMS}")),
    };
    if n == 0 {
        return Err(format!("{s}: a budget of 0 allows nothing"));
    }
    let Some(n) = n.checked_mul(per) else {
        return Err(format!("{s}: too large"));
    };
    match unit {
        "turns" => Ok(BudgetPart::Turns(n)),
        _ => Ok(BudgetPart::Secs(n)),
    }
}

/// The caps `parts` give, refusing a unit given twice (`1h,30m`).
pub fn limits(parts: &[BudgetPart]) -> Result<Limits> {
    let mut out = Limits::default();
    for part in parts {
        let (slot, n, unit) = match *part {
            BudgetPart::Secs(n) => (&mut out.secs, n, "time"),
            BudgetPart::Turns(n) => (&mut out.turns, n, "turns"),
        };
        if slot.is_some() {
            bail!("the budget gives {unit} twice");
        }
        *slot = Some(n);
    }
    Ok(out)
}

/// Comma-separated parts, as in config and on the command line.
pub fn parse_limits(s: &str) -> Result<Limits, String> {
    let parts = s
        .split(',')
        .map(parse_part)
        .collect::<Result<Vec<_>, _>>()?;
    limits(&parts).map_err(|e| format!("{s}: {e}"))
}

/// A change to a budget: `+` raises each unit given by so much (`+1h`,
/// `+50turns`), `=` sets it (`=2h`).
pub fn parse_change(s: &str) -> Result<Change, String> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('+') {
        return parse_limits(rest).map(Change::Add);
    }
    if let Some(rest) = s.strip_prefix('=') {
        return parse_limits(rest).map(Change::Set);
    }
    Err(format!(
        "{s}: start a change with + to raise the budget (+1h) or = to set it (=2h)"
    ))
}

/// `limits` as `--budget` takes them: `2h,40turns`; `none` for no cap.
pub fn label(limits: Limits) -> String {
    let mut parts = Vec::new();
    if let Some(secs) = limits.secs {
        parts.push(match secs {
            s if s % 3600 == 0 => format!("{}h", s / 3600),
            s if s % 60 == 0 => format!("{}m", s / 60),
            s => format!("{s}s"),
        });
    }
    if let Some(turns) = limits.turns {
        parts.push(format!("{turns}turns"));
    }
    match parts.is_empty() {
        true => "none".into(),
        false => parts.join(","),
    }
}

/// `change` as `plete task budget` takes it: `+1h`, `=2h,40turns`.
pub fn change_label(change: Change) -> String {
    match change {
        Change::Add(limits) => format!("+{}", label(limits)),
        Change::Set(limits) => format!("={}", label(limits)),
    }
}

/// `had` once `change` is made: `+` raises each limit it gives, which
/// must be there to raise, `=` sets each; a unit it does not give is kept.
pub fn changed(had: Limits, change: Change) -> Result<Limits> {
    match change {
        Change::Set(set) => Ok(Limits {
            secs: set.secs.or(had.secs),
            turns: set.turns.or(had.turns),
        }),
        Change::Add(add) => {
            let raise = |had: Option<i64>, add: Option<i64>, unit: &str| match (had, add) {
                (_, None) => Ok(had),
                (Some(had), Some(add)) => Ok(Some(had.saturating_add(add))),
                (None, Some(_)) => bail!("there is no {unit} limit to raise; set one with `=`"),
            };
            Ok(Limits {
                secs: raise(had.secs, add.secs, "time")?,
                turns: raise(had.turns, add.turns, "turn")?,
            })
        }
    }
}

/// `task`'s effective mode as it is acted on. A value that cannot be read
/// is warned of and taken as `on`: a typo must not stop a task being held.
pub fn mode_or_on(app: &App, task: &TaskRecord) -> Mode {
    effective_mode(app, task).map_or_else(
        |e| {
            warn_once(format!("plete: {e:#}; budgets are enforced as `on`"));
            Mode::On
        },
        |(mode, _)| mode,
    )
}

/// Say `warning` on stderr once per process: a long-lived process reads a
/// bad mode on every charge.
fn warn_once(warning: String) {
    static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&warning) {
        eprintln!("{warning}");
        said.push(warning);
    }
}

/// `[budget] mode` alone, as a review sees it: it has no task to carry an
/// override. Unreadable, it is `on`, as in [`mode_or_on`].
pub fn global_off(app: &App) -> bool {
    global_mode(app) == Mode::Off
}

fn global_mode(app: &App) -> Mode {
    app.config.budget_policy().map_or_else(
        |e| {
            warn_once(format!("plete: {e:#}; budgets are enforced as `on`"));
            Mode::On
        },
        |policy| policy.mode,
    )
}

/// What a command that has just set a limit on `task` says, if its mode is
/// `off`: the limit is recorded and not enforced. The command prints it,
/// once.
pub fn limit_note(app: &App, task: &TaskRecord) -> Option<&'static str> {
    (mode_or_on(app, task) == Mode::Off)
        .then_some("plete: budget mode is off; the limit is recorded and not enforced")
}

/// What is left to spend under `under` (M19): for each unit, the least,
/// over it and each ancestor with a limit, of that limit less what its
/// subtree has used, never below 0. `None` where nothing above limits that
/// unit; the assistant has no budget of its own. A row whose owner's mode is
/// `off` is inert and limits nothing.
pub fn remaining(app: &App, under: &TaskRecord) -> Result<Limits> {
    let mut left = Limits::default();
    let mut chain = vec![under.clone()];
    chain.extend(app.db.ancestors(&under.id)?);
    for node in chain {
        let Some(row) = app.db.budget(&node.id)? else {
            continue;
        };
        if row.max_secs.is_none() && row.max_turns.is_none() {
            continue;
        }
        if mode_or_on(app, &node) == Mode::Off {
            continue;
        }
        let (secs, turns) = app.db.subtree_used(&node.id)?;
        left.secs = least(left.secs, row.max_secs.map(|max| (max - secs).max(0)));
        left.turns = least(left.turns, row.max_turns.map(|max| (max - turns).max(0)));
    }
    Ok(left)
}

/// `want` as `target`'s new limits in place of `had`, set by `by`, or why
/// it may not have them (M19): in neither unit may it be left more to
/// spend than is left above it, nor, for a node setting it, than the node
/// has left itself. No limit in a unit is always allowed: the ones above
/// still apply. Nor is a unit kept as it was, or lowered, checked: what
/// siblings spent may leave less above than a limit given before, and
/// that must not hold back a change to the other unit, or a cut. A target
/// whose mode is `off` has its limits unchecked.
pub fn cap(
    app: &App,
    target: &TaskRecord,
    by: &Caller,
    had: Limits,
    want: Limits,
) -> Result<Limits> {
    if mode_or_on(app, target) == Mode::Off {
        return Ok(want);
    }
    let room = room_above(app, target, by)?;
    let fits = |had: Option<i64>, want: Option<i64>, room: Option<i64>| match (had, want, room) {
        (Some(had), Some(want), _) if want <= had => true,
        (_, Some(want), Some(room)) => want <= room,
        _ => true,
    };
    if !fits(had.secs, want.secs, room.secs) || !fits(had.turns, want.turns, room.turns) {
        bail!(
            "{} is more than {} may have: {}, what it has used and what is left above it",
            label(want),
            super::label(target),
            room_label(room)
        );
    }
    Ok(want)
}

/// What `target`'s limits may come to, set by `by`: what it has used and
/// what is left above it, per unit; `None` where nothing above limits it.
fn room_above(app: &App, target: &TaskRecord, by: &Caller) -> Result<Limits> {
    let parent = match &target.parent_id {
        Some(id) => app.db.get_task(id)?,
        None => None,
    };
    let mut left = match &parent {
        Some(parent) => remaining(app, parent)?,
        None => Limits::default(),
    };
    if let Caller::Node(me) = by {
        let mine = remaining(app, me)?;
        left.secs = least(left.secs, mine.secs);
        left.turns = least(left.turns, mine.turns);
    }
    // What it has used, and what is left above it.
    let (secs, turns) = app.db.subtree_used(&target.id)?;
    Ok(Limits {
        secs: left.secs.map(|left| left.saturating_add(secs)),
        turns: left.turns.map(|left| left.saturating_add(turns)),
    })
}

/// `want` as an increase to `had` that `target` may be given, as a human's
/// `+` would be: not refused but reduced to the room above it (per unit, in
/// a unit it has a limit in; possibly 0).
pub fn room_for(app: &App, target: &TaskRecord, had: Limits, want: Limits) -> Result<Limits> {
    let room = room_above(app, target, &Caller::Root)?;
    let unit = |had: Option<i64>, want: Option<i64>, room: Option<i64>| match (want, room) {
        (Some(want), Some(room)) => Some(want.min((room - had.unwrap_or(0)).max(0))),
        (want, _) => want,
    };
    Ok(Limits {
        secs: unit(had.secs, want.secs, room.secs),
        turns: unit(had.turns, want.turns, room.turns),
    })
}

/// `room` as limits `--budget` takes back: time down to whole minutes,
/// as it is charged by the second; a unit with none of that left is said
/// so, as `0m` is no limit to give.
fn room_label(room: Limits) -> String {
    let secs = room.secs.map(|secs| secs / 60 * 60);
    let some = Limits {
        secs: secs.filter(|&secs| secs > 0),
        turns: room.turns.filter(|&turns| turns > 0),
    };
    let mut parts = Vec::new();
    if some.secs.is_some() || some.turns.is_some() {
        parts.push(format!("at most {}", label(some)));
    }
    if secs == Some(0) {
        parts.push("no time".to_string());
    }
    if room.turns == Some(0) {
        parts.push("no turns".to_string());
    }
    parts.join(" and ")
}

/// The budget threshold a check newly crossed (M21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Threshold {
    None,
    /// 80% of a limit used, by the node or above it.
    Warn80,
    /// A limit used up: the task it is on is paused.
    Hit100,
}

/// Check the budgets `node`'s use counts toward, its own and each
/// ancestor's, once it has been charged (M21). At 80% of a limit, the task
/// it is on is told, through its inbox, and its parent gets a `status`
/// report. At 100% the task is paused, with `budget` as the setter, which
/// leaves a pause or stop by anyone else as it is; above `node`, its parent
/// gets a `status` report, while `node`'s own Stop hook reports it. Each
/// threshold is told once until the limit changes. Interrupts nothing:
/// what runs finishes its turn and then gets nothing new. Returns
/// `Hit100` when this check newly holds `node` by a budget, for its
/// parent to be told it is blocked ([`report_blocked`]): its own used up,
/// or one above it while nothing held it already (a node its own budget
/// paused, and reported, is not reported again when one above follows).
/// Otherwise `Warn80` when an 80% was newly crossed, else `None`.
pub fn enforce(app: &App, node: &TaskRecord) -> Result<Threshold> {
    enforce_with(app, node, &Detached)
}

/// How a crossing under `auto` gets its classifier started.
pub trait Spawn {
    /// Start the classifier for `task` crossing `level`, and return: it
    /// never waits for it.
    fn classify(&self, app: &App, task: &TaskRecord, level: u8) -> Result<()>;
}

/// The real thing: a detached `plete budget classify`.
pub struct Detached;

impl Spawn for Detached {
    fn classify(&self, app: &App, task: &TaskRecord, level: u8) -> Result<()> {
        spawn_classifier(app, task, level)
    }
}

/// Where the detached classifier's own output goes, in the home.
const CLASSIFIER_LOG: &str = "classifier.log";

/// Start the classifier for `task` crossing `level`, detached, as
/// [`crate::status`] starts a drain: a hook has seconds to run. The test
/// binary is no plete, so a test that enforces starts none.
fn spawn_classifier(app: &App, task: &TaskRecord, level: u8) -> Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    spawn_classifier_with(app, task, level, &crate::paths::plete_exe()?)
}

/// [`spawn_classifier`] with the plete binary `exe`, spawned and let go.
pub fn spawn_classifier_with(
    app: &App,
    task: &TaskRecord,
    level: u8,
    exe: &std::path::Path,
) -> Result<()> {
    classify_command(app, task, level, exe)?
        .spawn()
        .context("start plete budget classify")?;
    Ok(())
}

/// The command that runs the classifier for `task` crossing `level`,
/// unspawned: detached from this process's group, with no task's identity
/// and the home passed on explicitly, its output in the home's log.
pub fn classify_command(
    app: &App,
    task: &TaskRecord,
    level: u8,
    exe: &std::path::Path,
) -> Result<std::process::Command> {
    use std::process::{Command, Stdio};
    let log = app.home.join(CLASSIFIER_LOG);
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .with_context(|| format!("open {}", log.display()))?;
    let mut cmd = Command::new("nohup");
    crate::env::set_home(&mut cmd, &app.home, app.new_home.as_deref());
    crate::env::remove_both(&mut cmd, crate::permissions::ASSISTANT_ENV);
    crate::env::remove_both(&mut cmd, tasks::TASK_ID_ENV);
    cmd.arg(exe)
        .args([
            "budget",
            "classify",
            &task.id,
            "--level",
            &level.to_string(),
        ])
        .arg("--apply")
        .current_dir(&app.home)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    Ok(cmd)
}

/// [`enforce`], starting a classifier for a crossing under `auto` with
/// `spawn`. The hook path only starts it: everything the classifier's
/// answer leads to, a late warning included, is done by that process.
pub fn enforce_with(app: &App, node: &TaskRecord, spawn: &dyn Spawn) -> Result<Threshold> {
    let held_before = super::run::hold(app, node)?.is_some();
    let mut crossed = Threshold::None;
    for task in &counted_toward(app, node)? {
        // A row is held to its owner's mode: `off` is inert, though what
        // the node used is still charged to it.
        let mode = mode_or_on(app, task);
        if mode == Mode::Off {
            continue;
        }
        let net = match mode {
            Mode::Auto => match app.config.budget_policy() {
                Ok(p) => Some(Net {
                    max_grows: i64::from(p.max_grows),
                    max_growth: i64::from(p.max_growth),
                }),
                // Not asked, and no classifier started: `on`, and said.
                Err(e) => {
                    warn_once(format!("plete: {e:#}; `auto` budgets are held as `on`"));
                    None
                }
            },
            _ => None,
        };
        // Read, paused and claimed in one go: a limit changed meanwhile is
        // checked as it now is, and only one of two checks at once tells,
        // or asks the classifier.
        let check = app.db.check_budget(
            &task.id,
            |row, used| match percent(row, used) {
                Some(pct) if pct >= 100 => 100,
                Some(pct) if pct >= 80 => 80,
                _ => 0,
            },
            net,
        )?;
        let Some(check) = check.filter(|c| c.newly) else {
            continue;
        };
        let (row, used) = (&check.row, check.used);
        // Asked, the classifier says what the user is told. If it cannot be
        // started, this is `on`.
        let mut asked = false;
        if let Some(level) = check.consult {
            match spawn.classify(app, task, level) {
                Ok(()) => asked = true,
                Err(e) => super::classifier::spawn_failed(app, task, level, &format!("{e:#}")),
            }
        }
        if check.net_hit {
            tell_parent(app, task, AUTO_LIMIT);
        }
        if check.level >= 100 && !asked && !stopped(app, task)? {
            tell_task_stuck(
                app,
                task,
                "budget used up",
                format!("budget used up ({}); paused", usage(row, used)),
            );
        }
        if check.level >= 100 {
            if task.id == node.id || !held_before {
                crossed = crossed.max(Threshold::Hit100);
            }
            // Not of one being stopped: a stop's own charge would report it
            // paused, and a stopped node's end is not reported (M18).
            if task.id != node.id && !stopped(app, task)? {
                tell_parent(
                    app,
                    task,
                    &format!("budget used up ({}); paused", usage(row, used)),
                );
            }
        } else {
            crossed = crossed.max(Threshold::Warn80);
            let pct = percent(row, used).unwrap_or(80);
            let usage = usage(row, used);
            tell_parent(app, task, &format!("budget {pct}% used ({usage})"));
            if !asked {
                warn_task(app, task, pct, &usage);
            }
        }
    }
    Ok(crossed)
}

/// What the parent is told of a row past the auto-growth limit.
pub const AUTO_LIMIT: &str = "auto-growth limit reached; paused as in on mode";

/// Tell `task`, through its inbox, that its budget is `pct`% used. Never
/// with its inbox held: [`enforce`] runs in its Stop hook, so under `auto`
/// the classifier's process says this, late.
pub(super) fn warn_task(app: &App, task: &TaskRecord, pct: i64, usage: &str) {
    let note = format!(
        "plete: your budget is {pct}% used ({usage}). At 100% you are paused; wrap up, \
         or report to ask for more."
    );
    let told = Inbox::lock(&tasks::task_dir(app, task))
        .and_then(|inbox| inbox.push_to(&note, None, Sender::Agent));
    if let Err(e) = told {
        eprintln!("plete: could not tell task {} its budget: {e:#}", task.slug);
    }
}

/// The nodes whose budgets what `node` uses counts toward: it and its
/// ancestors.
fn counted_toward(app: &App, node: &TaskRecord) -> Result<Vec<TaskRecord>> {
    let mut chain = vec![node.clone()];
    chain.extend(app.db.ancestors(&node.id)?);
    Ok(chain)
}

/// Check review `review`'s `[review]` limits once it has been charged, as
/// [`enforce`] checks a node's budget: at 80% of a limit it and whoever
/// asked for it are told, and at 100% it is paused until it is asked
/// again. Each threshold is told once until the limits change. Interrupts
/// nothing: what runs finishes its turn and then gets nothing new. Returns
/// `Hit100` when this check newly paused it, for whoever asked to be told
/// it is blocked ([`report_blocked_review`]), `Warn80` when an 80% was
/// newly crossed, else `None`.
pub fn enforce_review(app: &App, review: &ReviewRecord) -> Result<Threshold> {
    // `off` turns off all budgeting, a review's caps too. Only the global
    // mode: a review has no task to carry an override.
    if global_off(app) {
        return Ok(Threshold::None);
    }
    let check = app
        .db
        .check_review_budget(&review.id, |row, used| match percent(row, used) {
            Some(pct) if pct >= 100 => 100,
            Some(pct) if pct >= 80 => 80,
            _ => 0,
        })?;
    let Some(check) = check.filter(|c| c.newly) else {
        return Ok(Threshold::None);
    };
    if check.level >= 100 {
        tell_stuck(
            app,
            scope::Origin::review(app, review),
            &format!("review {}", review.label()),
            &review.slug,
            Link::Review(review.slug.clone()),
            "budget used up",
            format!("budget used up ({}); paused", usage(&check.row, check.used)),
        );
        return Ok(Threshold::Hit100);
    }
    let pct = percent(&check.row, check.used).unwrap_or(80);
    let usage = usage(&check.row, check.used);
    tell_asker(app, review, &format!("budget {pct}% used ({usage})"));
    let note = format!(
        "plete: this review is {pct}% of its [review] limits ({usage}). At 100% you are paused; \
         wrap up."
    );
    let told = Inbox::lock(&review::dir(app, review))
        .and_then(|inbox| inbox.push_to(&note, None, Sender::Agent));
    if let Err(e) = told {
        eprintln!(
            "plete: could not tell review {} its limits: {e:#}",
            review.slug
        );
    }
    Ok(Threshold::Warn80)
}

/// Tell whoever asked for `review` that its `[review]` limits are used up
/// and it is paused (see [`report_blocked`]).
pub fn report_blocked_review(app: &App, review: &ReviewRecord) {
    let Ok(Some(fresh)) = app.db.get_review(&review.id) else {
        return;
    };
    let used = (fresh.used_secs, fresh.used_turns);
    let body = format!(
        "budget used up ({}); blocked: budget. Paused until it is asked for again \
         (`plete review --rerun`)",
        usage(&fresh.budget(), used)
    );
    tell_asker(app, &fresh, &body);
}

/// A `status` report about `review` to whoever asked for it; what goes
/// wrong is warned of, not failed on.
fn tell_asker(app: &App, review: &ReviewRecord, body: &str) {
    if let Err(e) = reports::auto_status_review(app, review, StatusEvent::Budget, body, i64::MAX, 0)
    {
        eprintln!(
            "plete: could not report review {}'s limits: {e:#}",
            review.slug
        );
    }
}

/// Whether `task` is stopped, itself or above.
pub(super) fn stopped(app: &App, task: &TaskRecord) -> Result<bool> {
    Ok(app.db.effective_run_state(&task.id)?.0 == RunState::Stopped)
}

/// Tell `node`'s parent that a budget it counts toward is used up and it
/// is paused (M21): what [`enforce`] leaves to the node's own Stop hook,
/// or to the sweep that charged it. `blocked: budget`, naming whose budget
/// it was, its own or an ancestor's.
pub fn report_blocked(app: &App, node: &TaskRecord) {
    match blocked_body(app, node) {
        Ok(body) => tell_parent(app, node, &body),
        Err(e) => eprintln!("plete: could not report task {}'s budget: {e:#}", node.slug),
    }
}

/// `budget used up (…); blocked: budget, …`.
fn blocked_body(app: &App, node: &TaskRecord) -> Result<String> {
    let mut whose = String::new();
    for task in &counted_toward(app, node)? {
        let Some(row) = app.db.budget(&task.id)? else {
            continue;
        };
        if mode_or_on(app, task) == Mode::Off {
            continue;
        }
        let used = app.db.subtree_used(&task.id)?;
        if percent(&row, used).is_some_and(|pct| pct >= 100) {
            whose = match task.id == node.id {
                true => format!(" ({})", usage(&row, used)),
                false => format!(" under {} ({})", super::label(task), usage(&row, used)),
            };
            break;
        }
    }
    Ok(format!(
        "budget used up{whose}; blocked: budget. Paused until the budget is raised \
         (`plete task budget`) and it is resumed"
    ))
}

/// The most of any limit in `row` that `used` (seconds, turns) is, in per
/// cent; `None` with no limit.
pub fn percent(row: &BudgetRow, (secs, turns): (i64, i64)) -> Option<i64> {
    let of = |used: i64, max: Option<i64>| max.map(|max| used.saturating_mul(100) / max.max(1));
    of(secs, row.max_secs).max(of(turns, row.max_turns))
}

/// `48m of 1h, 16 of 20turns`.
pub fn usage(row: &BudgetRow, (secs, turns): (i64, i64)) -> String {
    let mut parts = Vec::new();
    if let Some(max) = row.max_secs {
        let max = label(Limits {
            secs: Some(max),
            turns: None,
        });
        parts.push(format!("{}m of {max}", secs / 60));
    }
    if let Some(max) = row.max_turns {
        parts.push(format!("{turns} of {max}turns"));
    }
    parts.join(", ")
}

/// A `status` report about `task` to its parent; what goes wrong is warned
/// of, not failed on. `task_budgets.warned` says what was told already, so
/// no earlier report holds this one back: none was sent at or after
/// `i64::MAX`.
pub(super) fn tell_parent(app: &App, task: &TaskRecord, body: &str) {
    if let Err(e) = reports::auto_status(app, task, StatusEvent::Budget, body, i64::MAX, 0) {
        eprintln!("plete: could not report task {}'s budget: {e:#}", task.slug);
    }
}

/// Tell the user `task` is stuck on its budget, `what` being why and `body`
/// the detail.
pub(super) fn tell_task_stuck(app: &App, task: &TaskRecord, what: &str, body: String) {
    let path = match super::tree_path(app, task) {
        Ok(path) => path,
        Err(e) => {
            eprintln!(
                "plete: could not tell the user {} is stuck: {e:#}",
                super::label(task)
            );
            return;
        }
    };
    tell_stuck(
        app,
        scope::Origin::task(app, task),
        &super::label(task),
        &path,
        Link::Task(task.slug.clone()),
        what,
        body,
    );
}

/// Tell the user something is stuck on a budget: at any depth. Once per
/// crossing, as the check that crossed it claims it.
fn tell_stuck(
    app: &App,
    origin: Result<scope::Origin>,
    label: &str,
    path: &str,
    link: Link,
    what: &str,
    body: String,
) {
    let origin = match origin {
        Ok(origin) => origin,
        Err(e) => {
            eprintln!("plete: could not tell the user {label} is stuck: {e:#}");
            return;
        }
    };
    let raise = scope::Raise {
        raised: scope::Raised::Stuck,
        kind: "stuck",
        reference: None,
        title: format!("plete: {label} is stuck: {what}"),
        subtitle: Some(path.to_string()),
        body,
        link: Some(link),
    };
    scope::raise(app, &origin, raise);
}

fn least(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::db::tasks::{RunState, Setter, TaskKind, TaskState};
    use crate::db::Database;
    use crate::messages;

    /// An index in a tempdir with the assistant, manager `m` under it and
    /// worker `w` under `m`.
    fn lab() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let app = App {
            config: config::load_or_create(&home).unwrap(),
            db: Database::open(&config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        let root = super::super::root(&app).unwrap();
        for (slug, kind, parent) in [
            ("m", TaskKind::Work, root.id.as_str()),
            ("w", TaskKind::Work, "m"),
        ] {
            app.db
                .insert_task(&TaskRecord {
                    id: slug.into(),
                    slug: slug.into(),
                    name: slug.into(),
                    project: None,
                    kind,
                    state: TaskState::Active,
                    created_at: 0,
                    last_activity: 0,
                    parent_id: Some(parent.into()),
                    placement: crate::placement::for_new(),
                    run_state: RunState::Run,
                    run_state_by: None,
                    max_children: None,
                })
                .unwrap();
        }
        (dir, app)
    }

    fn get(app: &App, id: &str) -> TaskRecord {
        app.db.get_task(id).unwrap().unwrap()
    }

    #[test]
    fn effective_mode_is_the_nearest_override_else_the_global_one() {
        let (_dir, mut app) = lab();
        let (m, w) = (get(&app, "m"), get(&app, "w"));
        let of = |app: &App, t: &TaskRecord| effective_mode(app, t).unwrap();
        assert_eq!(of(&app, &w), (Mode::On, Source::Global));
        app.config.budget.mode = Some("off".into());
        assert_eq!(of(&app, &w), (Mode::Off, Source::Global));
        // An override on `m` is inherited by `w`.
        app.db.set_budget_mode("m", Some("auto")).unwrap();
        assert_eq!(of(&app, &m), (Mode::Auto, Source::Task("m".into())));
        assert_eq!(of(&app, &w), (Mode::Auto, Source::Task("m".into())));
        // One on `w` wins over it.
        app.db.set_budget_mode("w", Some("on")).unwrap();
        assert_eq!(of(&app, &w), (Mode::On, Source::Task("w".into())));
        assert_eq!(of(&app, &m).0, Mode::Auto);
        // `inherit` clears it.
        app.db.set_budget_mode("w", None).unwrap();
        assert_eq!(of(&app, &w), (Mode::Auto, Source::Task("m".into())));
        app.db.set_budget_mode("m", None).unwrap();
        assert_eq!(of(&app, &w), (Mode::Off, Source::Global));
    }

    #[test]
    fn a_mode_only_row_has_no_limit_to_count() {
        let (_dir, app) = lab();
        let w = get(&app, "w");
        app.db.set_budget_mode("w", Some("off")).unwrap();
        let row = app.db.budget("w").unwrap().unwrap();
        assert_eq!(percent(&row, (100, 5)), None);
        assert_eq!(usage(&row, (100, 5)), "");
        assert_eq!(remaining(&app, &w).unwrap(), Limits::default());
    }

    #[test]
    fn effective_mode_refuses_what_it_cannot_read() {
        let (_dir, mut app) = lab();
        let w = get(&app, "w");
        app.db.set_budget_mode("m", Some("sometimes")).unwrap();
        let err = effective_mode(&app, &w).unwrap_err().to_string();
        assert!(err.contains("budget mode of m"), "{err}");
        app.db.set_budget_mode("m", None).unwrap();
        app.config.budget.mode = Some("sometimes".into());
        let err = effective_mode(&app, &w).unwrap_err().to_string();
        assert!(err.contains("[budget] mode"), "{err}");
    }

    /// The bodies of plete's budget reports about `id`.
    fn budget_reports(app: &App, id: &str) -> Vec<String> {
        let conn = rusqlite::Connection::open(config::index_path(&app.home)).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT body FROM task_reports WHERE task_id = ?1 AND kind = 'status' ORDER BY id",
            )
            .unwrap();
        stmt.query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .filter(|b| b.starts_with("budget") || b == AUTO_LIMIT)
            .collect()
    }

    fn inbox(app: &App, id: &str) -> Vec<String> {
        let dir = tasks::task_dir(app, &get(app, id));
        let queued = messages::Inbox::lock(&dir).unwrap().read().unwrap();
        queued.into_iter().map(|q| q.message).collect()
    }

    #[test]
    fn eighty_per_cent_is_told_once_and_a_hundred_pauses() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", None, Some(100)).unwrap();
        let w = get(&app, "w");
        app.db.charge("w", 0, 79).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::None);
        assert!(budget_reports(&app, "m").is_empty());

        assert!(crate::notify::queued(&app.home).is_empty());
        app.db.charge("w", 0, 1).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::Warn80);
        assert_eq!(
            budget_reports(&app, "m"),
            ["budget 80% used (80 of 100turns)"]
        );
        let note = inbox(&app, "m");
        assert_eq!(note.len(), 1);
        assert!(
            note[0].starts_with("plete: your budget is 80% used"),
            "{note:?}"
        );
        assert_eq!(app.db.budget("m").unwrap().unwrap().warned, 80);

        // Not again, an idle report about it in between or not.
        crate::reports::auto_status(&app, &get(&app, "m"), StatusEvent::Idle, "idle 9m", 1, 0)
            .unwrap();
        app.db.charge("w", 0, 5).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::None);
        assert_eq!(budget_reports(&app, "m").len(), 1);
        assert_eq!(inbox(&app, "m").len(), 1);
        assert_eq!(get(&app, "m").run_state, RunState::Run);

        // At 100% the task above is paused, inline, by its budget, and its
        // parent told.
        app.db.charge("w", 0, 15).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::Hit100);
        let m = get(&app, "m");
        assert_eq!(
            (m.run_state, m.run_state_by),
            (RunState::Paused, Some(Setter::Budget))
        );
        assert_eq!(
            budget_reports(&app, "m")[1],
            "budget used up (100 of 100turns); paused"
        );
        // The user hears of it as stuck, whatever the depth; 80% was not.
        let told = crate::notify::queued(&app.home);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].why, crate::notify::Why::Stuck);
        assert_eq!(told[0].title, "plete: task m is stuck: budget used up");
        assert_eq!(told[0].task.as_deref(), Some("m"));
        assert_eq!(told[0].link.as_deref(), Some("plete://task/m"));
        assert_eq!(get(&app, "w").run_state, RunState::Run);
        // Told once.
        app.db.charge("w", 0, 1).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::None);
        assert_eq!(budget_reports(&app, "m").len(), 2);
    }

    #[test]
    fn a_node_at_its_own_limit_is_paused_and_left_to_its_stop_hook_to_report() {
        let (_dir, app) = lab();
        app.db.set_budget_max("w", Some(600), None).unwrap();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        app.db.charge("w", 600, 1).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Hit100);
        let w = get(&app, "w");
        assert_eq!(
            (w.run_state, w.run_state_by),
            (RunState::Paused, Some(Setter::Budget))
        );
        assert!(budget_reports(&app, "w").is_empty());
        // m, at 16%, is left alone.
        assert_eq!(get(&app, "m").run_state, RunState::Run);
        assert!(budget_reports(&app, "m").is_empty());
    }

    #[test]
    fn one_charge_spending_a_node_and_its_parent_pauses_both() {
        let (_dir, app) = lab();
        app.db.set_budget_max("w", None, Some(10)).unwrap();
        app.db.set_budget_max("m", None, Some(10)).unwrap();
        app.db.charge("w", 0, 10).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Hit100);
        for id in ["w", "m"] {
            let t = get(&app, id);
            assert_eq!(
                (t.run_state, t.run_state_by),
                (RunState::Paused, Some(Setter::Budget)),
                "{id}"
            );
        }
        // w's own Stop hook reports it; m is reported here.
        assert!(budget_reports(&app, "w").is_empty());
        assert_eq!(
            budget_reports(&app, "m"),
            ["budget used up (10 of 10turns); paused"]
        );
    }

    #[test]
    fn a_node_its_own_budget_held_is_not_blocked_again_by_one_above() {
        let (_dir, app) = lab();
        app.db.set_budget_max("w", None, Some(10)).unwrap();
        app.db.set_budget_max("m", None, Some(15)).unwrap();
        app.db.charge("w", 0, 10).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Hit100);
        // The rest of its turn uses m's up: m's parent is told of m, but w,
        // reported blocked already, is not reported again.
        app.db.charge("w", 0, 5).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::None);
        assert_eq!(
            (get(&app, "m").run_state, get(&app, "m").run_state_by),
            (RunState::Paused, Some(Setter::Budget))
        );
        assert_eq!(
            budget_reports(&app, "m"),
            ["budget used up (15 of 15turns); paused"]
        );
    }

    #[test]
    fn a_spent_budget_leaves_a_users_stop_as_it_is() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", None, Some(10)).unwrap();
        app.db
            .set_run_state("m", RunState::Stopped, Some(&Setter::User))
            .unwrap();
        app.db.charge("w", 0, 10).unwrap();
        // w, held by m's stop already, is not newly blocked by the budget.
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::None);
        let m = get(&app, "m");
        assert_eq!(
            (m.run_state, m.run_state_by),
            (RunState::Stopped, Some(Setter::User))
        );
        // Nor is m, being stopped, reported paused by its budget.
        assert!(budget_reports(&app, "m").is_empty());
        // Nor a user's pause.
        app.db.set_run_state("m", RunState::Run, None).unwrap();
        app.db
            .set_run_state("m", RunState::Paused, Some(&Setter::User))
            .unwrap();
        app.db.set_warned("m", 0).unwrap();
        enforce(&app, &get(&app, "w")).unwrap();
        assert_eq!(get(&app, "m").run_state_by, Some(Setter::User));
    }

    #[test]
    fn a_new_limit_tells_the_thresholds_again() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        app.db.charge("w", 2880, 0).unwrap();
        let w = get(&app, "w");
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::Warn80);
        assert_eq!(budget_reports(&app, "m"), ["budget 80% used (48m of 1h)"]);
        // `+1h`: 48m of 2h is under 80%, and told again once it is not.
        app.db.set_budget_max("m", Some(7200), None).unwrap();
        assert_eq!(app.db.budget("m").unwrap().unwrap().warned, 0);
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::None);
        app.db.charge("w", 3000, 0).unwrap();
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::Warn80);
        assert_eq!(budget_reports(&app, "m").len(), 2);
    }

    /// A review the assistant asked for, with `[review]`'s turns capped.
    fn add_review(app: &App, turns: i64) -> ReviewRecord {
        let root = super::super::root(app).unwrap();
        add_review_by(app, turns, &root.id)
    }

    /// A review of `turns` turns asked for by task `by`.
    fn add_review_by(app: &App, turns: i64, by: &str) -> ReviewRecord {
        let mut r = ReviewRecord::new("r".into(), "r".into(), "github.com/acme/api", 7, 0);
        r.requested_by = Some(by.into());
        app.db.insert_review(&r).unwrap();
        std::fs::create_dir_all(review::dir(app, &r)).unwrap();
        app.db
            .set_review_budget_max("r", None, Some(turns))
            .unwrap();
        r
    }

    /// A review spends apart from the budgets of the tree, and they apart
    /// from it: only its own limits hold it, it tells whoever asked for it
    /// at 80%, and at 100% it is paused until it is asked again.
    #[test]
    fn a_review_is_held_to_its_own_limits_and_tells_the_one_who_asked() {
        let (_dir, app) = lab();
        let r = add_review(&app, 5);
        app.db.set_budget_max("m", None, Some(10)).unwrap();
        app.db.charge_review("r", 600, 4).unwrap();
        assert_eq!(app.db.subtree_used("m").unwrap(), (0, 0));
        assert_eq!(enforce_review(&app, &r).unwrap(), Threshold::Warn80);
        assert_eq!(app.db.budget("m").unwrap().unwrap().warned, 0);
        let root = super::super::root(&app).unwrap();
        let told = app.db.reports_for("r", 10).unwrap();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].to_id, root.id);
        assert!(told[0].body.starts_with("budget 80% used"), "{told:?}");
        // Not again.
        assert_eq!(enforce_review(&app, &r).unwrap(), Threshold::None);

        // m spent by w: r runs on, and is held only by its own limits.
        app.db.charge("w", 0, 10).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Hit100);
        app.db.set_run_state("m", RunState::Run, None).unwrap();
        assert!(!app.db.get_review("r").unwrap().unwrap().paused);
        app.db.charge_review("r", 0, 1).unwrap();
        assert_eq!(enforce_review(&app, &r).unwrap(), Threshold::Hit100);
        assert!(app.db.get_review("r").unwrap().unwrap().paused);
        report_blocked_review(&app, &r);
        let told = app.db.reports_for("r", 10).unwrap();
        assert!(
            told[0].body.starts_with("budget used up (5 of 5turns)"),
            "{told:?}"
        );
    }

    #[test]
    fn an_off_row_is_charged_but_never_warns_pauses_reports_or_notifies() {
        let (_dir, app) = lab();
        app.db.set_budget_mode("w", Some("off")).unwrap();
        app.db.set_budget_max("w", None, Some(10)).unwrap();
        let w = get(&app, "w");
        // `Hit100` is all that has a caller report a task blocked
        // (`report_blocked`): past its limit, an off row never returns it.
        for turns in [8, 2, 5] {
            app.db.charge("w", 0, turns).unwrap();
            let at = enforce(&app, &w).unwrap();
            assert_eq!(at, Threshold::None);
            assert_ne!(at, Threshold::Hit100);
        }
        assert_eq!(get(&app, "w").run_state, RunState::Run);
        assert!(budget_reports(&app, "w").is_empty());
        assert!(budget_reports(&app, "m").is_empty());
        assert!(inbox(&app, "w").is_empty());
        assert!(crate::notify::queued(&app.home).is_empty());
        let row = app.db.budget("w").unwrap().unwrap();
        assert_eq!((row.used_turns, row.warned), (15, 0));
        assert_eq!(app.db.subtree_used("m").unwrap(), (0, 15));
    }

    #[test]
    fn a_node_off_under_an_on_parent_still_counts_toward_and_is_held_by_the_parent() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", None, Some(10)).unwrap();
        app.db.set_budget_mode("w", Some("off")).unwrap();
        app.db.set_budget_max("w", None, Some(5)).unwrap();
        app.db.charge("w", 0, 10).unwrap();
        let w = get(&app, "w");
        assert_eq!(enforce(&app, &w).unwrap(), Threshold::Hit100);
        // The parent's row crossed and paused the parent; w's own is inert.
        let m = get(&app, "m");
        assert_eq!(
            (m.run_state, m.run_state_by),
            (RunState::Paused, Some(Setter::Budget))
        );
        assert_eq!(get(&app, "w").run_state, RunState::Run);
        assert_eq!(app.db.budget("w").unwrap().unwrap().warned, 0);
        assert_eq!(app.db.budget("m").unwrap().unwrap().warned, 100);
        // The report names the parent's row, not w's inert one.
        report_blocked(&app, &w);
        let told = budget_reports(&app, "w");
        assert!(told[0].contains("under task m (10 of 10turns)"), "{told:?}");
    }

    #[test]
    fn an_off_ancestors_limit_binds_nothing_below_it() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        let (m, w) = (get(&app, "m"), get(&app, "w"));
        let want = |b: &str| parse_limits(b).unwrap();
        let none = Limits::default();
        assert!(cap(&app, &w, &Caller::Root, none, want("2h")).is_err());
        assert_eq!(remaining(&app, &m).unwrap(), want("1h"));
        app.db.set_budget_mode("m", Some("off")).unwrap();
        assert_eq!(remaining(&app, &m).unwrap(), Limits::default());
        assert_eq!(remaining(&app, &w).unwrap(), Limits::default());
        assert_eq!(
            cap(&app, &w, &Caller::Root, none, want("2h")).unwrap(),
            want("2h")
        );
        // An `on` row set under it by a user still binds.
        app.db.set_budget_mode("w", Some("on")).unwrap();
        app.db.set_budget_max("w", Some(1800), None).unwrap();
        assert_eq!(remaining(&app, &w).unwrap(), want("30m"));
    }

    #[test]
    fn the_off_note_is_said_only_while_the_mode_is_off() {
        let (_dir, mut app) = lab();
        let w = get(&app, "w");
        assert_eq!(limit_note(&app, &w), None);
        app.db.set_budget_mode("m", Some("off")).unwrap();
        assert_eq!(
            limit_note(&app, &w),
            Some("plete: budget mode is off; the limit is recorded and not enforced")
        );
        app.db.set_budget_mode("w", Some("auto")).unwrap();
        assert_eq!(limit_note(&app, &w), None);
        app.db.set_budget_mode("w", None).unwrap();
        app.db.set_budget_mode("m", None).unwrap();
        app.config.budget.mode = Some("off".into());
        assert!(limit_note(&app, &w).is_some());
    }

    #[test]
    fn a_target_that_is_off_may_have_more_than_is_left() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        let w = get(&app, "w");
        let want = parse_limits("5h").unwrap();
        assert!(cap(&app, &w, &Caller::Root, Limits::default(), want).is_err());
        app.db.set_budget_mode("w", Some("off")).unwrap();
        assert_eq!(
            cap(&app, &w, &Caller::Root, Limits::default(), want).unwrap(),
            want
        );
    }

    #[test]
    fn off_reads_the_global_mode_only_for_a_reviews_caps() {
        let (_dir, mut app) = lab();
        // Asked for by task m, which is the one whose mode could matter.
        add_review_by(&app, 5, "m");
        app.db.charge_review("r", 0, 5).unwrap();
        let hold = |app: &App| {
            let r = app.db.get_review("r").unwrap().unwrap();
            enforce_review(app, &r).unwrap()
        };
        let paused = |app: &App| app.db.get_review("r").unwrap().unwrap().paused;
        let stuck = |app: &App| crate::notify::queued(&app.home).len();
        // Asked again: its caps are given afresh and the pause lifted.
        let rerun = |app: &App| {
            app.db.set_review_budget_max("r", None, Some(50)).unwrap();
            assert!(app.db.resume_review("r", false).unwrap());
            app.db.set_review_budget_max("r", None, Some(5)).unwrap();
        };

        // m's own `off` is not the review's: with `[budget] mode` on, it
        // is held at 100% and the user told it is stuck.
        app.db.set_budget_mode("m", Some("off")).unwrap();
        app.config.budget.mode = Some("on".into());
        assert_eq!(hold(&app), Threshold::Hit100);
        assert!(paused(&app));
        assert_eq!(stuck(&app), 1);
        rerun(&app);

        // Global `off` turns it off, whatever m says: nothing is held,
        // told or recorded.
        app.db.set_budget_mode("m", Some("on")).unwrap();
        app.config.budget.mode = Some("off".into());
        assert_eq!(hold(&app), Threshold::None);
        assert!(!paused(&app));
        assert_eq!(app.db.get_review("r").unwrap().unwrap().warned, 0);
        assert_eq!(stuck(&app), 1, "no new notification");
        assert!(app.db.reports_for("r", 10).unwrap().is_empty());

        // `auto` leaves review caps as in `on`.
        for mode in ["auto", "on"] {
            app.config.budget.mode = Some(mode.into());
            app.db.set_review_budget_max("r", None, Some(5)).unwrap();
            assert_eq!(hold(&app), Threshold::Hit100, "{mode}");
            assert!(paused(&app), "{mode}");
            rerun(&app);
        }
    }

    #[test]
    fn a_limit_is_capped_by_what_is_left_above_and_the_setters_own() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), Some(20)).unwrap();
        app.db.charge("w", 1200, 5).unwrap();
        app.db.charge("m", 600, 0).unwrap();
        let w = get(&app, "w");
        let want = |b: &str| parse_limits(b).unwrap();
        let none = Limits::default();
        // m has 30m left; w has used 20m of it, so may have 50m.
        assert_eq!(
            cap(&app, &w, &Caller::Root, none, want("50m")).unwrap(),
            want("50m")
        );
        let err = cap(&app, &w, &Caller::User, none, want("51m")).unwrap_err();
        assert!(err.to_string().contains("at most 50m,20turns"), "{err}");
        assert!(cap(&app, &w, &Caller::Root, none, want("21turns")).is_err());
        // No limit in a unit is no more than what is above allows.
        assert_eq!(
            cap(&app, &w, &Caller::Root, none, Limits::default()).unwrap(),
            Limits::default()
        );
        // Under nothing with a limit, anything goes.
        let m = get(&app, "m");
        assert_eq!(
            cap(&app, &m, &Caller::Root, none, want("9h")).unwrap(),
            want("9h")
        );
        // A node setting it is held to what it has left itself.
        let err = cap(&app, &m, &Caller::Node(m.clone()), none, want("2h")).unwrap_err();
        assert!(err.to_string().contains("at most 1h,20turns"), "{err}");
    }

    #[test]
    fn a_refusal_gives_a_limit_the_budget_takes_back() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        // m's subtree has used 20m34s of its 1h, w 20m of that: w may
        // have 59m26s, which charges by the second leave.
        app.db.charge("w", 1200, 0).unwrap();
        app.db.charge("m", 34, 0).unwrap();
        let w = get(&app, "w");
        let want = |b: &str| parse_limits(b).unwrap();
        let none = Limits::default();
        let err = cap(&app, &w, &Caller::User, none, want("2h")).unwrap_err();
        assert!(err.to_string().contains(": at most 59m, what"), "{err}");
        // Down to the minute, what is shown is allowed.
        assert!(cap(&app, &w, &Caller::User, none, want("59m")).is_ok());
        // Under a minute, or no turns, left is said so.
        let (_dir, app) = lab();
        app.db.set_budget_max("m", Some(3600), Some(5)).unwrap();
        app.db.charge("m", 3570, 5).unwrap();
        let w = get(&app, "w");
        let err = cap(&app, &w, &Caller::User, none, want("1m,1turns")).unwrap_err();
        assert!(
            err.to_string().contains(": no time and no turns, what"),
            "{err}"
        );
    }

    #[test]
    fn a_kept_or_lowered_unit_is_not_held_to_what_siblings_left() {
        let (_dir, app) = lab();
        // m's 100 turns, 80 of them given to w, while m (as a sibling of w
        // would) has spent 50: 40 are left above w, which used 10.
        app.db.set_budget_max("m", None, Some(100)).unwrap();
        app.db.set_budget_max("w", None, Some(80)).unwrap();
        app.db.charge("m", 0, 50).unwrap();
        app.db.charge("w", 0, 10).unwrap();
        let w = get(&app, "w");
        let want = |b: &str| parse_limits(b).unwrap();
        let had = want("80turns");
        // A time limit, keeping its turns.
        assert_eq!(
            cap(&app, &w, &Caller::User, had, want("2h,80turns")).unwrap(),
            want("2h,80turns")
        );
        // A cut, still above the room.
        assert_eq!(
            cap(&app, &w, &Caller::User, had, want("60turns")).unwrap(),
            want("60turns")
        );
        // A raise is still held to it.
        let err = cap(&app, &w, &Caller::User, had, want("81turns")).unwrap_err();
        assert!(err.to_string().contains("at most 50turns"), "{err}");
        // As is a limit it had none of.
        assert!(cap(&app, &w, &Caller::User, Limits::default(), want("51turns")).is_err());
    }

    #[test]
    fn a_threshold_is_claimed_once_and_checked_against_the_limit_as_it_is() {
        let (_dir, app) = lab();
        app.db.set_budget_max("m", None, Some(10)).unwrap();
        app.db.charge("w", 0, 10).unwrap();
        let level = |row: &BudgetRow, used| match percent(row, used) {
            Some(pct) if pct >= 100 => 100,
            Some(pct) if pct >= 80 => 80,
            _ => 0,
        };
        let first = app.db.check_budget("m", level, None).unwrap().unwrap();
        assert_eq!((first.level, first.newly), (100, true));
        // A second check at once tells nothing, though it still pauses.
        app.db.set_run_state("m", RunState::Run, None).unwrap();
        let second = app.db.check_budget("m", level, None).unwrap().unwrap();
        assert_eq!((second.level, second.newly), (100, false));
        assert_eq!(get(&app, "m").run_state, RunState::Paused);
        // A limit raised before a check is checked as raised: no pause, and
        // its thresholds are left to be told.
        app.db.set_run_state("m", RunState::Run, None).unwrap();
        app.db.set_budget_max("m", None, Some(20)).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::None);
        assert_eq!(get(&app, "m").run_state, RunState::Run);
        assert_eq!(app.db.budget("m").unwrap().unwrap().warned, 0);
        app.db.charge("w", 0, 6).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Warn80);
        app.db.charge("w", 0, 4).unwrap();
        assert_eq!(enforce(&app, &get(&app, "w")).unwrap(), Threshold::Hit100);
        assert!(app
            .db
            .check_budget("nothing", level, None)
            .unwrap()
            .is_none());
    }

    #[test]
    fn parses_each_part() {
        assert_eq!(parse_part("4h"), Ok(BudgetPart::Secs(4 * 3600)));
        assert_eq!(parse_part(" 30m "), Ok(BudgetPart::Secs(1800)));
        assert_eq!(parse_part("20turns"), Ok(BudgetPart::Turns(20)));
    }

    #[test]
    fn refuses_cost_zero_and_anything_else() {
        let err = parse_part("$5").unwrap_err();
        assert!(err.contains("#26"), "{err}");
        assert!(parse_part("5$").unwrap_err().contains("#26"));
        assert!(parse_part("0h").unwrap_err().contains("0"));
        assert!(parse_part("0turns").is_err());
        for bad in [
            "",
            "h",
            "4",
            "4d",
            "4 h",
            "-1h",
            "+1h",
            "1.5h",
            "4hours",
            "99999999999999999999h",
        ] {
            assert!(parse_part(bad).is_err(), "{bad}");
        }
        assert!(parse_part("9223372036854775807h")
            .unwrap_err()
            .contains("too large"));
    }

    #[test]
    fn limits_refuse_a_unit_given_twice() {
        assert_eq!(limits(&[]).unwrap(), Limits::default());
        assert_eq!(
            limits(&[BudgetPart::Secs(3600), BudgetPart::Turns(20)]).unwrap(),
            Limits {
                secs: Some(3600),
                turns: Some(20)
            }
        );
        let err = limits(&[BudgetPart::Secs(3600), BudgetPart::Secs(60)]).unwrap_err();
        assert!(err.to_string().contains("time twice"), "{err}");
        let err = limits(&[BudgetPart::Turns(1), BudgetPart::Turns(2)]).unwrap_err();
        assert!(err.to_string().contains("turns twice"), "{err}");
        assert!(parse_limits("1h,30m").is_err());
        assert_eq!(
            parse_limits("1h,20turns"),
            Ok(Limits {
                secs: Some(3600),
                turns: Some(20)
            })
        );
    }

    #[test]
    fn a_change_raises_or_sets_only_the_units_it_gives() {
        let had = Limits {
            secs: Some(3600),
            turns: None,
        };
        let change = |s: &str| changed(had, parse_change(s).unwrap());
        assert_eq!(
            change("+30m").unwrap(),
            Limits {
                secs: Some(5400),
                turns: None
            }
        );
        assert_eq!(
            change("=2h,40turns").unwrap(),
            Limits {
                secs: Some(7200),
                turns: Some(40)
            }
        );
        assert_eq!(
            change("=10turns").unwrap(),
            Limits {
                secs: Some(3600),
                turns: Some(10)
            }
        );
        // No limit is no cap: there is nothing to raise.
        let e = change("+5turns").unwrap_err().to_string();
        assert!(e.contains("no turn limit to raise"), "{e}");
    }

    #[test]
    fn parses_changes() {
        assert_eq!(
            parse_change("+1h"),
            Ok(Change::Add(Limits {
                secs: Some(3600),
                turns: None
            }))
        );
        assert_eq!(
            parse_change("+50turns"),
            Ok(Change::Add(Limits {
                secs: None,
                turns: Some(50)
            }))
        );
        assert_eq!(
            parse_change("=2h,10turns"),
            Ok(Change::Set(Limits {
                secs: Some(7200),
                turns: Some(10)
            }))
        );
        for bad in ["1h", "+", "=", "+$5", "+0h", "+1h,+1h", "=1h,2h", "-1h"] {
            assert!(parse_change(bad).is_err(), "{bad}");
        }
        assert!(parse_change("1h").unwrap_err().contains("start a change"));
    }
    /// What a spawner was asked to start, as `(slug, level)`.
    #[derive(Default)]
    struct Recorder {
        asked: std::sync::Mutex<Vec<(String, u8)>>,
        fail: bool,
    }

    impl Spawn for Recorder {
        fn classify(&self, _: &App, task: &TaskRecord, level: u8) -> Result<()> {
            if self.fail {
                bail!("no such program");
            }
            self.asked.lock().unwrap().push((task.slug.clone(), level));
            Ok(())
        }
    }

    impl Recorder {
        fn asked(&self) -> Vec<(String, u8)> {
            self.asked.lock().unwrap().clone()
        }
    }

    fn auto_lab() -> (tempfile::TempDir, App) {
        let (dir, app) = lab();
        app.db.set_budget_mode("m", Some("auto")).unwrap();
        app.db.set_budget_max("m", None, Some(100)).unwrap();
        (dir, app)
    }

    #[test]
    fn a_crossing_under_auto_starts_one_classifier_and_holds_back_the_inbox_note() {
        let (_dir, app) = auto_lab();
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        app.db.charge("w", 0, 79).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert!(spawn.asked().is_empty());
        app.db.charge("w", 0, 1).unwrap();
        assert_eq!(enforce_with(&app, &w, &spawn).unwrap(), Threshold::Warn80);
        assert_eq!(spawn.asked(), [("m".to_string(), 80)]);
        // The task is not told yet (the classifier's process does, late, if
        // it must); its parent is.
        assert!(inbox(&app, "m").is_empty());
        assert_eq!(
            budget_reports(&app, "m"),
            ["budget 80% used (80 of 100turns)"]
        );
        let row = app.db.budget("m").unwrap().unwrap();
        assert_eq!((row.warned, row.consulted), (80, 80));
        // Not again at 85%.
        app.db.charge("w", 0, 5).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert_eq!(spawn.asked().len(), 1);
    }

    #[test]
    fn a_hundred_pauses_first_and_the_classifier_says_what_the_user_is_told() {
        let (_dir, app) = auto_lab();
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        // Straight past 80: one run, at 100.
        app.db.charge("w", 0, 100).unwrap();
        assert_eq!(enforce_with(&app, &w, &spawn).unwrap(), Threshold::Hit100);
        assert_eq!(spawn.asked(), [("m".to_string(), 100)]);
        let m = get(&app, "m");
        assert_eq!(
            (m.run_state, m.run_state_by),
            (RunState::Paused, Some(Setter::Budget))
        );
        // The parent is told it is paused; the user waits for the answer.
        assert_eq!(
            budget_reports(&app, "m"),
            ["budget used up (100 of 100turns); paused"]
        );
        assert!(crate::notify::queued(&app.home).is_empty());
        // A failure to start one is `on`: the user is told at once.
        let (_dir, app) = auto_lab();
        let w = get(&app, "w");
        app.db.charge("w", 0, 100).unwrap();
        let failing = Recorder {
            fail: true,
            ..Recorder::default()
        };
        enforce_with(&app, &w, &failing).unwrap();
        assert_eq!(crate::notify::queued(&app.home).len(), 1);
        let log =
            std::fs::read_to_string(crate::permissions::actions_log_for(&app, &get(&app, "m")))
                .unwrap();
        assert!(
            log.contains("budget.classify") && log.contains("no such program"),
            "{log}"
        );
    }

    #[test]
    fn a_failed_start_at_80_is_the_normal_warning() {
        let (_dir, app) = auto_lab();
        let w = get(&app, "w");
        app.db.charge("w", 0, 80).unwrap();
        let failing = Recorder {
            fail: true,
            ..Recorder::default()
        };
        enforce_with(&app, &w, &failing).unwrap();
        assert_eq!(inbox(&app, "m").len(), 1);
    }

    #[test]
    fn a_human_change_asks_again_and_on_and_off_never_ask() {
        let (_dir, app) = auto_lab();
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        app.db.charge("w", 0, 80).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        app.db.set_budget_max("m", None, Some(200)).unwrap();
        assert_eq!(app.db.budget("m").unwrap().unwrap().consulted, 0);
        app.db.charge("w", 0, 80).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert_eq!(spawn.asked().len(), 2);
        for mode in ["on", "off"] {
            let (_dir, app) = auto_lab();
            app.db.set_budget_mode("m", Some(mode)).unwrap();
            let (w, spawn) = (get(&app, "w"), Recorder::default());
            app.db.charge("w", 0, 100).unwrap();
            enforce_with(&app, &w, &spawn).unwrap();
            assert!(spawn.asked().is_empty(), "{mode}");
        }
    }

    #[test]
    fn a_parent_and_a_child_crossing_together_are_each_asked_deepest_first() {
        let (_dir, app) = auto_lab();
        app.db.set_budget_max("w", None, Some(50)).unwrap();
        app.db.set_budget_mode("w", Some("auto")).unwrap();
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        app.db.charge("w", 0, 100).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert_eq!(
            spawn.asked(),
            [("w".to_string(), 100), ("m".to_string(), 100)]
        );
    }

    #[test]
    fn the_same_crossing_seen_twice_or_at_once_is_asked_once() {
        let (dir, app) = auto_lab();
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        app.db.charge("w", 0, 80).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert_eq!(spawn.asked().len(), 1);

        // Two hooks at once, each with its own connection.
        app.db.set_budget_max("m", None, Some(100)).unwrap();
        let home = dir.path().canonicalize().unwrap();
        let spawn = std::sync::Arc::new(Recorder::default());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (home, spawn) = (home.clone(), spawn.clone());
                std::thread::spawn(move || {
                    let app = App {
                        config: config::load_or_create(&home).unwrap(),
                        db: Database::open(&config::index_path(&home)).unwrap(),
                        new_home: None,
                        home,
                    };
                    enforce_with(&app, &get(&app, "w"), spawn.as_ref()).unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(spawn.asked().len(), 1, "{:?}", spawn.asked());
    }

    #[test]
    fn past_the_safety_net_a_crossing_is_on_and_the_parent_is_told_once() {
        let (_dir, app) = auto_lab();
        app.db.set_grown("m", None, Some(100), 3);
        let (w, spawn) = (get(&app, "w"), Recorder::default());
        app.db.charge("w", 0, 80).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert!(spawn.asked().is_empty());
        // As `on`: the task is told, and the parent, once, of the net.
        assert_eq!(inbox(&app, "m").len(), 1);
        assert_eq!(
            budget_reports(&app, "m"),
            [AUTO_LIMIT, "budget 80% used (80 of 100turns)"]
        );
        app.db.charge("w", 0, 20).unwrap();
        enforce_with(&app, &w, &spawn).unwrap();
        assert!(spawn.asked().is_empty());
        let told = budget_reports(&app, "m");
        assert_eq!(
            told.iter().filter(|b| *b == AUTO_LIMIT).count(),
            1,
            "{told:?}"
        );
        // Paused, and the user told as under `on`.
        assert_eq!(get(&app, "m").run_state, RunState::Paused);
        assert_eq!(crate::notify::queued(&app.home).len(), 1);
    }

    #[test]
    fn the_real_spawn_is_a_detached_plete_with_no_identity_and_the_home() {
        let (_dir, mut app) = auto_lab();
        app.new_home = Some(app.home.join("new"));
        let m = get(&app, "m");
        let cmd = classify_command(&app, &m, 80, std::path::Path::new("/x/plete")).unwrap();
        assert_eq!(cmd.get_program(), "nohup");
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert_eq!(
            args,
            ["/x/plete", "budget", "classify", "m", "--level", "80", "--apply"]
        );
        assert_eq!(cmd.get_current_dir(), Some(app.home.as_path()));
        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().to_string(), v.map(|v| v.to_owned())))
            .collect();
        for name in ["PLETE_HOME", "JEET_HOME"] {
            assert_eq!(
                envs.get(name).cloned().flatten().as_deref(),
                Some(app.home.as_os_str()),
                "{name}"
            );
        }
        assert_eq!(
            envs.get("PLETE_NEW_HOME").cloned().flatten().as_deref(),
            app.new_home.as_deref().map(|p| p.as_os_str())
        );
        for name in [
            "PLETE_TASK_ID",
            "JEET_TASK_ID",
            "PLETE_ASSISTANT",
            "JEET_ASSISTANT",
        ] {
            assert_eq!(envs.get(name), Some(&None), "{name} is removed");
        }
        let debug = format!("{cmd:?}");
        assert!(debug.contains("nohup"), "{debug}");
        // Output to the home's log, none from stdin: a `Command` does not say
        // so, but the log is there once it is built.
        assert!(app.home.join("classifier.log").is_file());
    }

    #[test]
    fn spawning_returns_at_once_and_leaves_the_classifier_running() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, app) = auto_lab();
        let m = get(&app, "m");
        let marker = dir.path().join("marker");
        let exe = dir.path().join("slow-plete");
        std::fs::write(
            &exe,
            format!("#!/bin/sh\nsleep 3\ntouch {}\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let mut spawned = spawn_classifier_with(&app, &m, 80, &exe);
        // A fork elsewhere may hold the file just written open for a moment.
        for _ in 0..20 {
            match &spawned {
                Err(e) if format!("{e:#}").contains("busy") => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    spawned = spawn_classifier_with(&app, &m, 80, &exe);
                }
                _ => break,
            }
        }
        spawned.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(!marker.exists());
        // And it runs on by itself.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !marker.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(marker.exists());
    }
}
