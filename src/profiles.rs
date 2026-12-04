//! Agent profiles: named definitions a task's agent is started as
//! (`plete task new --agent <name>`), which the user writes and edits.
//!
//! A profile is `<name>.md`, or `<name>/AGENT.md` beside a `skills/` folder
//! of its own: TOML between `+++` lines (what the agent runs with, what the
//! task is granted and may spend), then the instructions its brief gains.
//! The first found wins, in this order: the task's project's `agents/`,
//! `$PLETE_HOME/agents/`, the built-ins. Profiles are never read from a
//! repository: a checkout's text is untrusted, and a profile is trusted
//! instructions and a grant.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use crate::config::{PrMode, RoleRules};
use crate::context::App;
use crate::manager::budget;
use crate::permissions;

/// `budget = "default"`: `[tasks] default_budget`, as a manager gets.
pub const DEFAULT_BUDGET: &str = "default";

/// The fence around a profile's settings.
const FENCE: &str = "+++";

/// The file a profile kept as a folder is read from.
const FOLDER_FILE: &str = "AGENT.md";

/// Most bytes a profile's file may hold.
pub const MAX_BYTES: u64 = 64 * 1024;

/// The built-in profiles, by name: what a task is started as when none is
/// named, and what a manager does.
const BUILTINS: &[(&str, &str)] = &[("default", DEFAULT), ("planner", PLANNER)];

const DEFAULT: &str = r#"+++
description = "A task's agent as plete starts one: its brief, and nothing added"
+++
"#;

const PLANNER: &str = include_str!("profiles/planner.md");

/// The skills plete ships for its profiles, by name.
const BUILTIN_SKILLS: &[(&str, &str)] =
    &[("plete-planner", include_str!("profiles/planner-SKILL.md"))];

/// Where a profile was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Builtin,
    /// `$PLETE_HOME/agents/`.
    User(PathBuf),
    /// A project's `agents/`.
    Project {
        project: String,
        path: PathBuf,
    },
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::Builtin => "built-in".into(),
            Source::User(_) => "user".into(),
            Source::Project { project, .. } => format!("project {project}"),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Source::Builtin => None,
            Source::User(path) | Source::Project { path, .. } => Some(path),
        }
    }
}

/// A profile's settings, the TOML between its `+++` lines. Each is unset
/// unless the file sets it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// One line for `plete agents ls`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The colour of its tag in the TUI: a terminal colour's name (`red`,
    /// `lightblue`), a 256-colour index (`0`-`255`) or `#rrggbb`. Unset, a
    /// built-in has its own and any other gets one from its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// The model its agent runs, over `[models]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What a task made as it may do, unless `--allow` names it; cut to its
    /// parent's as any grant is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// What it may spend unless `--budget` names it: `4h`, `2h,40turns`, or
    /// `default` for `[tasks] default_budget`, cut to what is left above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<String>,
    /// How its budget is enforced unless `--budget-mode` names it: `on`,
    /// `off` or `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_mode: Option<String>,
    /// How many active tasks it may keep under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_children: Option<u32>,
    /// Its PR policy unless `--pr` names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrMode>,
    /// Skills copied into the task: the profile's own `skills/`, the
    /// project's, or plete's built-in ones, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// MCP servers for its agent: a JSON file's path, relative to the
    /// profile, or the servers inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Mcp>,
    /// Environment its agent starts with.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Harness rules added for its agent, as `[permissions.task]`'s.
    #[serde(default, skip_serializing_if = "RoleRules::is_empty")]
    pub permissions: RoleRules,
    /// How often its agent is woken when idle, as `15m` (s, m, h or d; at
    /// least a minute), unless `--wake` names one; `plete watch` sends the
    /// wake-ups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<String>,
    /// When its agent's session is ended for a fresh one, while idle: after
    /// so many turns, so many hours, or whichever comes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<Rotate>,
    /// Opts into a cached warm-up session ([`crate::warmup`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup: Option<crate::warmup::Config>,
}

/// `rotate` in a profile: `{ turns = 200, hours = 6 }`, either key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rotate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<u32>,
}

/// `mcp` in a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Mcp {
    /// A file in the harness's own format, relative to the profile.
    File(String),
    /// Servers by name, each as the harness takes it.
    Servers {
        servers: BTreeMap<String, toml::Value>,
    },
}

/// A profile, read and checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub source: Source,
    pub settings: Settings,
    /// The instructions its agent's brief gains; may be empty.
    pub body: String,
}

/// A profile file that did not read, for `plete agents ls` to show.
#[derive(Debug)]
pub struct Broken {
    pub name: String,
    pub path: PathBuf,
    pub error: anyhow::Error,
}

/// Refuse a name that is no profile's: one plete can use as a file name
/// and a command-line word.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !name.starts_with(['-', '_']);
    if !ok {
        bail!(
            "{name:?} is no profile name: use lowercase letters, digits, `-` and `_`, \
             at most 64, starting with a letter or digit"
        );
    }
    Ok(())
}

/// Split `text` into its settings and its body. A file with no `+++` line
/// first is all body, with nothing set.
pub fn parse(text: &str) -> Result<(Settings, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Blank lines before the fence do not hide it.
    let text = text.trim_start_matches(['\n', '\r', ' ', '\t']);
    let Some(rest) = strip_fence_line(text) else {
        return Ok((Settings::default(), text.trim().to_string()));
    };
    let (front, body) = match find_fence(rest) {
        Some((front, body)) => (front, body),
        None => bail!("its settings start with `{FENCE}` but no `{FENCE}` line ends them"),
    };
    let settings: Settings = toml::from_str(front).context("its settings")?;
    check(&settings)?;
    Ok((settings, body.trim().to_string()))
}

/// `text` after a first line that is the fence alone.
fn strip_fence_line(text: &str) -> Option<&str> {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    (first.trim_end() == FENCE).then_some(rest)
}

/// The settings and what follows the fence line that ends them.
fn find_fence(rest: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == FENCE {
            return Some((&rest[..at], &rest[at + line.len()..]));
        }
        at += line.len();
    }
    None
}

/// Refuse settings plete cannot honour, so a mistake shows when the file is
/// read rather than when a task starts.
fn check(s: &Settings) -> Result<()> {
    if let Some(names) = &s.allow {
        for name in names {
            if permissions::capability(name.trim()).is_none() {
                bail!("allow: {name} is not a capability");
            }
        }
    }
    if let Some(b) = s.budget.as_deref().filter(|b| *b != DEFAULT_BUDGET) {
        budget::parse_limits(b).map_err(|e| anyhow::anyhow!("budget: {e}"))?;
    }
    if let Some(mode) = &s.budget_mode {
        budget::Mode::parse(mode).map_err(|e| anyhow::anyhow!("budget_mode: {e}"))?;
    }
    if let Some(color) = &s.color {
        parse_color(color).map_err(|e| anyhow::anyhow!("color: {e}"))?;
    }
    if let Some(wake) = &s.wake {
        match crate::config::parse_wake(wake) {
            Ok(Some(_)) => {}
            Ok(None) => bail!("wake: leave it out for no wake-ups; `off` is for `--wake`"),
            Err(e) => bail!("wake: {e}"),
        }
    }
    if let Some(rotate) = &s.rotate {
        if rotate.turns.is_none() && rotate.hours.is_none() {
            bail!("rotate: give turns, hours or both");
        }
        if rotate.turns == Some(0) || rotate.hours == Some(0) {
            bail!("rotate: turns and hours are at least 1");
        }
    }
    if s.max_children == Some(0) {
        bail!("max_children = 0 allows nothing; give at least 1");
    }
    for skill in &s.skills {
        if skill.is_empty() || skill.contains(['/', '\\']) || skill.starts_with('.') {
            bail!("skills: {skill:?} is no skill's name");
        }
    }
    for key in s.env.keys() {
        let valid = !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            bail!("env: {key:?} is no variable's name");
        }
        if key.starts_with("PLETE_") || key.starts_with("JEET_") {
            bail!("env: {key} is plete's own; a profile may not set it");
        }
    }
    if let Some(w) = &s.warmup {
        crate::warmup::check(w)?;
    }
    if let Some(Mcp::File(path)) = &s.mcp {
        if path.trim().is_empty() {
            bail!("mcp: give a file's path, or [mcp.servers.<name>] tables");
        }
    }
    Ok(())
}

/// A profile's `color`: a named terminal colour, a 256-colour index or
/// `#rrggbb`.
pub fn parse_color(text: &str) -> Result<Color> {
    match text.trim().parse::<Color>() {
        Ok(Color::Reset) | Err(_) => bail!(
            "{text:?} is no colour: use a name such as `red` or `lightblue`, \
             an index from 0 to 255, or `#rrggbb`"
        ),
        Ok(color) => Ok(color),
    }
}

/// Hues for profiles with no colour of their own: 256-colour indices
/// apart from each other and from every colour a task's row already uses
/// (the 16 named ones, and the dim grey), so a tag never reads as a status.
const PALETTE: [u8; 12] = [33, 37, 71, 80, 98, 134, 141, 166, 172, 175, 179, 204];

/// The colour of a profile's tag: its own `color`, else a built-in's, else
/// one picked from its name, always the same for a name.
pub fn tag_color(name: &str, own: Option<&str>) -> Color {
    if let Some(color) = own.and_then(|c| parse_color(c).ok()) {
        return color;
    }
    match name {
        "planner" => return Color::Indexed(214),
        "default" => return Color::Indexed(109),
        _ => {}
    }
    // FNV-1a: fixed, unlike the std hasher, so a colour never changes.
    let hash = name.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    Color::Indexed(PALETTE[(hash % PALETTE.len() as u64) as usize])
}

/// The folder user profiles are kept in, in each home.
pub fn user_dirs(app: &App) -> Vec<PathBuf> {
    app.roots(crate::config::agents_root)
}

/// The folder project `project`'s profiles are kept in.
pub fn project_dir(app: &App, project: &str) -> PathBuf {
    app.item_dir(crate::config::projects_root, project)
        .join("agents")
}

/// Where a new user (or, with `project`, project) profile goes.
pub fn new_path(app: &App, name: &str, project: Option<&str>) -> PathBuf {
    let dir = match project {
        Some(project) => project_dir(app, project),
        None => app.new_root(crate::config::agents_root),
    };
    dir.join(format!("{name}.md"))
}

/// The file profile `name` is read from, broken or not, as [`find`] looks:
/// the project's, then each home's. Nothing for a built-in, or none.
pub fn file_of(app: &App, name: &str, project: Option<&str>) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = project.map(|p| project_dir(app, p)).into_iter().collect();
    dirs.extend(user_dirs(app));
    dirs.iter().find_map(|dir| in_dir(dir, name))
}

/// `settings` with what may be secret hidden: env values and MCP servers
/// written inline, for showing to whoever asks.
pub fn redacted(settings: &Settings) -> Settings {
    let mut s = settings.clone();
    for value in s.env.values_mut() {
        *value = "<hidden>".into();
    }
    if let Some(Mcp::Servers { servers }) = &mut s.mcp {
        for value in servers.values_mut() {
            *value = toml::Value::String("<hidden>".into());
        }
    }
    s
}

/// The file of profile `name` in `dir`, as a file or a folder.
fn in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let file = dir.join(format!("{name}.md"));
    if file.is_file() {
        return Some(file);
    }
    let folder = dir.join(name).join(FOLDER_FILE);
    folder.is_file().then_some(folder)
}

/// Read the profile at `path`.
fn read(name: &str, path: &Path, source: Source) -> Result<Profile> {
    let len = std::fs::metadata(path)
        .with_context(|| format!("read {}", path.display()))?
        .len();
    if len > MAX_BYTES {
        bail!(
            "{} is {len} bytes; a profile holds at most {MAX_BYTES}",
            path.display()
        );
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let (settings, body) = parse(&text).with_context(|| format!("profile {name}"))?;
    Ok(Profile {
        name: name.to_string(),
        source,
        settings,
        body,
    })
}

/// The built-in profile `name`.
fn builtin(name: &str) -> Option<Profile> {
    let (_, text) = BUILTINS.iter().find(|(n, _)| *n == name)?;
    let (settings, body) = parse(text).expect("a built-in profile reads");
    Some(Profile {
        name: name.to_string(),
        source: Source::Builtin,
        settings,
        body,
    })
}

/// Profile `name` as a task in `project` sees it: the first found of the
/// project's, the user's and the built-ins. A file that does not read is an
/// error, not a fall through to the next.
pub fn find(app: &App, name: &str, project: Option<&str>) -> Result<Profile> {
    check_name(name)?;
    if let Some(project) = project {
        if let Some(path) = in_dir(&project_dir(app, project), name) {
            let source = Source::Project {
                project: project.to_string(),
                path: path.clone(),
            };
            return read(name, &path, source);
        }
    }
    for dir in user_dirs(app) {
        if let Some(path) = in_dir(&dir, name) {
            return read(name, &path, Source::User(path.clone()));
        }
    }
    match builtin(name) {
        Some(profile) => Ok(profile),
        None => bail!("no profile named {name}; `plete agents ls` lists them"),
    }
}

/// Every profile a task in `project` may be started as, by name, the one
/// that wins for each; and the files that did not read.
pub fn list(app: &App, project: Option<&str>) -> (Vec<Profile>, Vec<Broken>) {
    let mut names: Vec<(String, PathBuf, Source)> = Vec::new();
    let mut dirs: Vec<(PathBuf, Option<&str>)> = Vec::new();
    if let Some(project) = project {
        dirs.push((project_dir(app, project), Some(project)));
    }
    dirs.extend(user_dirs(app).into_iter().map(|d| (d, None)));
    for (dir, project) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let file = e.file_name().to_string_lossy().to_string();
                match file.strip_suffix(".md") {
                    Some(name) if path.is_file() => Some((name.to_string(), path)),
                    _ if path.join(FOLDER_FILE).is_file() => Some((file, path.join(FOLDER_FILE))),
                    _ => None,
                }
            })
            .collect();
        found.sort();
        for (name, path) in found {
            if names.iter().any(|(n, _, _)| *n == name) {
                continue;
            }
            let source = match project {
                Some(project) => Source::Project {
                    project: project.to_string(),
                    path: path.clone(),
                },
                None => Source::User(path.clone()),
            };
            names.push((name, path, source));
        }
    }
    let (mut profiles, mut broken) = (Vec::new(), Vec::new());
    for (name, path, source) in names {
        match check_name(&name).and_then(|_| read(&name, &path, source)) {
            Ok(profile) => profiles.push(profile),
            Err(error) => broken.push(Broken { name, path, error }),
        }
    }
    for (name, _) in BUILTINS {
        let shadowed =
            profiles.iter().any(|p| p.name == *name) || broken.iter().any(|b| b.name == *name);
        if !shadowed {
            profiles.extend(builtin(name));
        }
    }
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    (profiles, broken)
}

/// Whether a built-in profile of `name` exists, which a user's file of the
/// same name shadows.
pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|(n, _)| *n == name)
}

/// The text a new profile starts as: `from`'s whole file, or a starter.
pub fn starter(name: &str, from: Option<&Profile>) -> Result<String> {
    if let Some(from) = from {
        return match from.source.path() {
            Some(path) => {
                std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
            }
            None => Ok(BUILTINS
                .iter()
                .find(|(n, _)| *n == from.name)
                .map(|(_, text)| text.to_string())
                .unwrap_or_default()),
        };
    }
    Ok(format!(
        r##"+++
description = "What a task started as {name} is for"
# color = "#d78700"                # its tag in the TUI: a name, 0-255 or #rrggbb
# model = "sonnet"                 # the model its agent runs, over [models]
# allow = ["task.create", "worktree.add"]   # its grant unless --allow names one
# budget = "2h,40turns"            # what it may spend unless --budget names it
# budget_mode = "auto"             # on, off or auto, unless --budget-mode names it
# max_children = 4                 # active tasks it may keep under it
# pr = "draft"                     # auto, draft or ask
# wake = "15m"                     # wake it when idle, via `plete watch`; --wake overrides
# rotate = {{ turns = 200, hours = 6 }}   # a fresh session when idle, after either
# skills = ["my-skill"]            # from this profile's skills/, the project's, or built-in
# mcp = "{name}.mcp.json"          # MCP servers, a file beside this one
# env = {{ RUST_LOG = "info" }}
# [permissions]                    # harness rules, as [permissions.task]
# allow = ["Bash(cargo test:*)"]
+++
Instructions for an agent started as {name}: they follow its brief each
time a session starts.
"##
    ))
}

/// The profile `task` was started as, read afresh (an edit takes effect at
/// its next start); none for one given no `--agent`. A profile gone or
/// broken since is an error: its agent is not started without it.
pub fn of_task(app: &App, task: &crate::db::tasks::TaskRecord) -> Result<Option<Profile>> {
    match app.db.task_agent(&task.id)? {
        Some(name) => find(app, &name, task.project.as_deref())
            .map(Some)
            .with_context(|| format!("task {} is started as profile {name}", task.slug)),
        None => Ok(None),
    }
}

/// The file `profile`'s MCP servers are in, for its agent's launch: its
/// own file, relative to it, or the servers it names inline written to
/// `inline` as `{"mcpServers": {…}}`. None when it names none.
pub fn mcp_file(profile: &Profile, inline: &Path) -> Result<Option<PathBuf>> {
    match &profile.settings.mcp {
        None => Ok(None),
        Some(Mcp::File(file)) => {
            let base = profile.source.path().and_then(Path::parent);
            let path = match base {
                Some(base) => base.join(file),
                None => PathBuf::from(file),
            };
            if !path.is_file() {
                bail!(
                    "profile {}: mcp: {} is no file",
                    profile.name,
                    path.display()
                );
            }
            Ok(Some(path))
        }
        Some(Mcp::Servers { servers }) => {
            let servers = serde_json::to_value(servers)?;
            let json = serde_json::json!({ "mcpServers": servers });
            if let Some(dir) = inline.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("create {}", dir.display()))?;
            }
            write_private(inline, &serde_json::to_vec_pretty(&json)?)?;
            Ok(Some(inline.to_path_buf()))
        }
    }
}

/// Write `bytes` to `path`, readable by the user alone: inline servers may
/// carry tokens.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    options
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .with_context(|| format!("write {}", path.display()))
}

/// Copy the skills `profile` names into `task_dir`'s `.claude/skills/`,
/// each from the profile's own `skills/`, else the project's, else plete's
/// built-in ones; written again at each start, so an edit reaches the task.
/// Returns a warning for each it could not find or copy.
pub fn install_skills(
    app: &App,
    profile: &Profile,
    project: Option<&str>,
    task_dir: &Path,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let own = profile
        .source
        .path()
        .filter(|p| p.file_name().is_some_and(|f| f == FOLDER_FILE))
        .and_then(Path::parent)
        .map(|dir| dir.join("skills"));
    let project_skills =
        project.map(|p| app.item_dir(crate::config::projects_root, p).join("skills"));
    let skills_root = task_dir.join(".claude").join("skills");
    // Written as the user, into a directory the agent writes: never through
    // a link it left there.
    for dir in [task_dir.join(".claude"), skills_root.clone()] {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
            warnings.push(format!(
                "profile {}: no skills installed: {} is a link",
                profile.name,
                dir.display()
            ));
            return warnings;
        }
    }
    for skill in &profile.settings.skills {
        let to = skills_root.join(skill);
        // Afresh each start; a link there goes, not what it points at.
        let cleared = match std::fs::symlink_metadata(&to) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&to),
            Ok(_) => std::fs::remove_file(&to),
            Err(_) => Ok(()),
        };
        if let Err(e) = cleared {
            warnings.push(format!(
                "profile {}: skill {skill} not installed: clear {}: {e}",
                profile.name,
                to.display()
            ));
            continue;
        }
        let from = [own.as_ref(), project_skills.as_ref()]
            .into_iter()
            .flatten()
            .map(|root| root.join(skill))
            .find(|dir| dir.join("SKILL.md").is_file());
        let done = match (from, BUILTIN_SKILLS.iter().find(|(n, _)| n == skill)) {
            (Some(from), _) => copy_dir(&from, &to),
            (None, Some((_, text))) => std::fs::create_dir_all(&to)
                .and_then(|_| std::fs::write(to.join("SKILL.md"), text))
                .map_err(Into::into),
            (None, None) => Err(anyhow::anyhow!(
                "it is in neither the profile's skills/, the project's, nor plete's"
            )),
        };
        if let Err(e) = done {
            warnings.push(format!(
                "profile {}: skill {skill} not installed: {e:#}",
                profile.name
            ));
        }
    }
    warnings
}

/// Copy directory `from` over `to`, files and folders; links are skipped.
fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)
                .with_context(|| format!("copy {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The section a task's brief gains from `profile`: its instructions, in
/// the user's words; nothing for a profile with none.
pub fn brief_section(profile: &Profile) -> Option<String> {
    if profile.body.trim().is_empty() {
        return None;
    }
    Some(format!(
        "<plete-profile name=\"{}\">\nYou were started as agent profile {}, which the user \
         wrote. Follow it alongside your brief.\n\n{}\n</plete-profile>",
        profile.name,
        profile.name,
        profile.body.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_reads_as_a_name_an_index_or_hex_and_a_bad_one_is_refused() {
        for (text, want) in [
            ("red", Color::Red),
            ("147", Color::Indexed(147)),
            ("#d78700", Color::Rgb(0xd7, 0x87, 0)),
        ] {
            let (s, _) = parse(&format!("+++\ncolor = \"{text}\"\n+++\n")).unwrap();
            assert_eq!(parse_color(s.color.as_deref().unwrap()).unwrap(), want);
        }
        for bad in ["", "300", "#12345", "nope", "reset"] {
            let err = parse(&format!("+++\ncolor = \"{bad}\"\n+++\n")).unwrap_err();
            assert!(format!("{err:#}").contains("color"), "{bad}: {err:#}");
        }
    }

    #[test]
    fn a_tag_colour_is_its_own_then_a_built_ins_then_stable_from_the_name() {
        assert_eq!(tag_color("x", Some("blue")), Color::Blue);
        assert_eq!(tag_color("planner", None), Color::Indexed(214));
        assert_eq!(tag_color("default", None), Color::Indexed(109));
        // A bad colour in a file falls back rather than failing a draw.
        assert_eq!(tag_color("piece", Some("zzz")), tag_color("piece", None));
        for name in ["builder", "piece", "elephant-goldfish", "docs"] {
            let Color::Indexed(i) = tag_color(name, None) else {
                panic!("{name}")
            };
            assert!(PALETTE.contains(&i));
            assert_eq!(tag_color(name, None), tag_color(name, None));
        }
    }

    #[test]
    fn a_warmup_section_reads_and_a_bad_one_is_refused() {
        let (s, _) = parse(
            "+++\n[warmup]\nprompt = \"map\"\nper = \"repo\"\n[warmup.refresh]\ncommits = false\n+++\nGo.",
        )
        .unwrap();
        let w = s.warmup.expect("warmup");
        assert_eq!(w.prompt, "map");
        assert_eq!(w.max_turns, 30);
        for bad in [
            "[warmup]\nprompt = \"m\"",
            "[warmup]\nprompt = \"m\"\nper = \"repo\"\nturns = 1",
            "[warmup]\nprompt = \"m\"\nper = \"repo\"\n[warmup.refresh]\nevery = \"25:00\"",
            "[warmup]\nprompt = \" \"\nper = \"repo\"",
            "[warmup]\nprompt = \"m\"\nper = \"repo\"\nmax_turns = 0",
        ] {
            assert!(parse(&format!("+++\n{bad}\n+++\n")).is_err(), "{bad}");
        }
        // Without it a profile is unchanged, and serializes without the key.
        let (s, _) = parse("+++\nmodel = \"x\"\n+++\n").unwrap();
        assert_eq!(s.warmup, None);
        assert!(!toml::to_string(&s).unwrap().contains("warmup"));
    }

    #[test]
    fn a_profile_may_set_wake_and_rotate() {
        let (s, _) =
            parse("+++\nwake = \"15m\"\nrotate = { turns = 200, hours = 6 }\n+++\n").unwrap();
        assert_eq!(s.wake.as_deref(), Some("15m"));
        assert_eq!(
            s.rotate,
            Some(Rotate {
                turns: Some(200),
                hours: Some(6)
            })
        );
        let (s, _) = parse("+++\nrotate = { hours = 2 }\n+++\n").unwrap();
        assert_eq!(s.rotate.unwrap().turns, None);
        // Written back as read.
        let text = toml::to_string(&s).unwrap();
        assert!(
            text.contains("hours = 2") && !text.contains("turns"),
            "{text}"
        );
        for (front, why) in [
            ("wake = \"30s\"", "the least is 1m"),
            ("wake = \"soon\"", "no interval"),
            ("wake = \"off\"", "leave it out"),
            ("rotate = {}", "give turns, hours or both"),
            ("rotate = { turns = 0 }", "at least 1"),
            ("rotate = { hours = 0, turns = 5 }", "at least 1"),
            ("rotate = { tokens = 5 }", "unknown field"),
        ] {
            let e = parse(&format!("+++\n{front}\n+++\n")).unwrap_err();
            assert!(format!("{e:#}").contains(why), "{front}: {e:#}");
        }
        // Unknown keys are still refused.
        assert!(parse("+++\nwakes = \"5m\"\n+++\n").is_err());
    }

    #[test]
    fn a_profile_is_its_settings_then_its_body() {
        let (s, body) = parse(
            "+++\ndescription = \"plans\"\nmodel = \"opus\"\nallow = [\"task.create\"]\n\
             budget = \"2h,40turns\"\nmax_children = 3\npr = \"ask\"\nskills = [\"a\"]\n\
             env = { RUST_LOG = \"info\" }\nmcp = \"x.json\"\n[permissions]\n\
             allow = [\"Bash(make:*)\"]\n+++\n\nPlan first.\n",
        )
        .unwrap();
        assert_eq!(s.description.as_deref(), Some("plans"));
        assert_eq!(s.model.as_deref(), Some("opus"));
        assert_eq!(s.max_children, Some(3));
        assert_eq!(s.pr, Some(PrMode::Ask));
        assert_eq!(s.env["RUST_LOG"], "info");
        assert_eq!(s.mcp, Some(Mcp::File("x.json".into())));
        assert_eq!(s.permissions.allow, ["Bash(make:*)"]);
        assert_eq!(body, "Plan first.");

        // Inline servers.
        let (s, _) = parse("+++\n[mcp.servers.docs]\ncommand = \"docs-mcp\"\n+++\n").unwrap();
        match s.mcp {
            Some(Mcp::Servers { servers }) => assert!(servers.contains_key("docs")),
            other => panic!("{other:?}"),
        }
        // Blank lines before the fence, and CRLF.
        let (s, body) = parse("\n\r\n+++\r\nmodel = \"x\"\r\n+++\r\nGo.\r\n").unwrap();
        assert_eq!((s.model.as_deref(), body.as_str()), (Some("x"), "Go."));
        // No settings: all body.
        let (s, body) = parse("Just do it.\n").unwrap();
        assert_eq!((s, body.as_str()), (Settings::default(), "Just do it."));
    }

    #[test]
    fn a_profile_plete_cannot_honour_is_refused_as_it_is_read() {
        let refused = |text: &str, says: &str| {
            let err = format!("{:#}", parse(text).unwrap_err());
            assert!(err.contains(says), "{text}: {err}");
        };
        refused("+++\nmodel = \"x\"\n", "no `+++` line ends them");
        refused("+++\nmodle = \"x\"\n+++\n", "unknown field");
        refused(
            "+++\nallow = [\"task.fly\"]\n+++\n",
            "task.fly is not a capability",
        );
        refused("+++\nbudget = \"$5\"\n+++\n", "budget");
        refused("+++\nbudget_mode = \"x\"\n+++\n", "budget_mode");
        parse("+++\nbudget_mode = \"auto\"\n+++\n").unwrap();
        refused("+++\nmax_children = 0\n+++\n", "allows nothing");
        refused("+++\nskills = [\"../x\"]\n+++\n", "no skill's name");
        refused("+++\nenv = { PLETE_HOME = \"/x\" }\n+++\n", "plete's own");
        refused(
            "+++\nenv = { \"A B\" = \"x\" }\n+++\n",
            "no variable's name",
        );
        // An old capability name is still one.
        parse("+++\nallow = [\"manager.create\"]\n+++\n").unwrap();
    }

    #[test]
    fn what_may_be_secret_is_hidden_when_shown() {
        let (s, _) = parse(
            "+++\nmodel = \"x\"\nenv = { TOKEN = \"s3cret\" }\n\
             [mcp.servers.docs]\nheaders = { auth = \"s3cret\" }\n+++\n",
        )
        .unwrap();
        let shown = toml::to_string(&redacted(&s)).unwrap();
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(shown.contains("TOKEN") && shown.contains("docs") && shown.contains("model"));
    }

    #[test]
    fn a_profiles_instructions_follow_the_brief_and_inline_servers_are_private() {
        assert_eq!(brief_section(&builtin("default").unwrap()), None);
        let section = brief_section(&builtin("planner").unwrap()).unwrap();
        assert!(
            section.starts_with("<plete-profile name=\"planner\">"),
            "{section}"
        );
        assert!(section.contains("notes/worklog.md"));

        let dir = tempfile::tempdir().unwrap();
        let (settings, body) =
            parse("+++\n[mcp.servers.docs]\ncommand = \"d\"\nargs = [\"-x\"]\n+++\n").unwrap();
        let p = Profile {
            name: "p".into(),
            source: Source::Builtin,
            settings,
            body,
        };
        let inline = dir.path().join("run/t/mcp.json");
        assert_eq!(mcp_file(&p, &inline).unwrap(), Some(inline.clone()));
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&inline).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["docs"]["args"][0], "-x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&inline).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A file it names must be there.
        let (settings, _) = parse("+++\nmcp = \"gone.json\"\n+++\n").unwrap();
        let p = Profile { settings, ..p };
        assert!(mcp_file(&p, &inline)
            .unwrap_err()
            .to_string()
            .contains("no file"));
    }

    /// A skill is written afresh into the task, never through a link the
    /// agent left where it goes.
    #[cfg(unix)]
    #[test]
    fn skills_are_installed_afresh_and_never_through_a_link() {
        let (dir, app) = app();
        let task = dir.path().join("task");
        let outside = dir.path().join("outside.md");
        std::fs::write(&outside, "keep").unwrap();
        let skill = task.join(".claude/skills/plete-planner");
        std::fs::create_dir_all(&skill).unwrap();
        std::os::unix::fs::symlink(&outside, skill.join("SKILL.md")).unwrap();
        let planner = builtin("planner").unwrap();
        assert!(install_skills(&app, &planner, None, &task).is_empty());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        let installed = skill.join("SKILL.md");
        assert!(!std::fs::symlink_metadata(&installed)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(std::fs::read_to_string(installed)
            .unwrap()
            .contains("plete-planner"));

        // A linked skills folder: nothing is written.
        let other = dir.path().join("other");
        std::fs::create_dir_all(task.join("x")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let task2 = task.join("x");
        std::os::unix::fs::symlink(&other, task2.join(".claude")).unwrap();
        let warnings = install_skills(&app, &planner, None, &task2);
        assert!(warnings[0].contains("is a link"), "{warnings:?}");
        assert!(std::fs::read_dir(&other).unwrap().next().is_none());
    }

    #[test]
    fn names_are_file_and_word_safe() {
        for ok in ["planner", "a", "doc-writer", "x_2"] {
            check_name(ok).unwrap();
        }
        for bad in ["", "Planner", "../x", "a b", "-x", "a/b", "a.md"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_built_ins_read() {
        for (name, _) in BUILTINS {
            let p = builtin(name).unwrap();
            assert!(p.settings.description.is_some(), "{name}");
        }
        let planner = builtin("planner").unwrap();
        assert_eq!(planner.settings.skills, ["plete-planner"]);
        assert!(!planner.body.is_empty());
        // The skill it names, which plete installs with it.
        for skill in &planner.settings.skills {
            let (_, text) = BUILTIN_SKILLS.iter().find(|(n, _)| n == skill).unwrap();
            assert!(text.starts_with(&format!("---\nname: {skill}\n")));
        }
    }

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let app = App {
            config: crate::config::Config::default(),
            db: crate::db::Database::open(&crate::config::index_path(&home)).unwrap(),
            new_home: None,
            home,
        };
        (dir, app)
    }

    /// A project's profile shadows the user's, which shadows a built-in; a
    /// folder works as a file does; a broken file is listed, not skipped,
    /// and found as an error.
    #[test]
    fn profiles_are_found_project_then_user_then_built_in() {
        let (_dir, app) = app();
        let user = app.home.join("agents");
        std::fs::create_dir_all(user.join("docs")).unwrap();
        std::fs::write(
            user.join("planner.md"),
            "+++\ndescription = \"mine\"\n+++\nMine.",
        )
        .unwrap();
        std::fs::write(user.join("docs/AGENT.md"), "Write docs.").unwrap();
        std::fs::write(user.join("bad.md"), "+++\nnope = 1\n+++\n").unwrap();
        let proj = project_dir(&app, "web");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("docs.md"), "Web docs.").unwrap();

        let planner = find(&app, "planner", None).unwrap();
        assert_eq!(planner.body, "Mine.");
        assert!(matches!(planner.source, Source::User(_)));
        assert_eq!(find(&app, "docs", None).unwrap().body, "Write docs.");
        let docs = find(&app, "docs", Some("web")).unwrap();
        assert_eq!(docs.body, "Web docs.");
        assert_eq!(docs.source.label(), "project web");
        assert_eq!(find(&app, "default", None).unwrap().source, Source::Builtin);
        assert!(format!("{:#}", find(&app, "bad", None).unwrap_err()).contains("unknown field"));
        assert!(find(&app, "none", None)
            .unwrap_err()
            .to_string()
            .contains("no profile named none"));

        let (profiles, broken) = list(&app, Some("web"));
        let names: Vec<(&str, String)> = profiles
            .iter()
            .map(|p| (p.name.as_str(), p.source.label()))
            .collect();
        assert_eq!(
            names,
            [
                ("default", "built-in".to_string()),
                ("docs", "project web".to_string()),
                ("planner", "user".to_string()),
            ]
        );
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].name, "bad");
    }

    #[test]
    fn a_bad_warmup_section_lists_the_profile_as_broken() {
        let (_dir, app) = app();
        let user = app.home.join("agents");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("good.md"),
            "+++\n[warmup]\nprompt = \"m\"\nper = \"repo\"\n+++\nGo.",
        )
        .unwrap();
        std::fs::write(
            user.join("typo.md"),
            "+++\n[warmup]\nprompt = \"m\"\nper = \"repo\"\nmax_turn = 3\n+++\nGo.",
        )
        .unwrap();
        let (profiles, broken) = list(&app, None);
        assert!(profiles.iter().any(|p| p.name == "good"));
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].name, "typo");
        assert!(format!("{:#}", broken[0].error).contains("max_turn"));
    }

    #[test]
    fn a_new_profile_starts_from_another_or_a_starter_that_reads() {
        let (s, _) = parse(&starter("docs", None).unwrap()).unwrap();
        assert!(s.description.unwrap().contains("docs"));
        let planner = builtin("planner").unwrap();
        assert_eq!(starter("p2", Some(&planner)).unwrap(), PLANNER);
    }

    /// The README's standing-agents recipe parses with the real types: the
    /// profile's settings, and the rule block in a config.
    #[test]
    fn the_readmes_standing_agent_recipe_parses() {
        let readme = include_str!("../README.md");
        let section = readme
            .split("#### Standing agents")
            .nth(1)
            .and_then(|rest| rest.split("\n### ").next())
            .expect("a Standing agents section");
        let fenced = |tag: &str| -> String {
            let open = format!("```{tag}\n");
            let rest = section.split(&open).nth(1).expect(tag);
            rest.split("\n```").next().unwrap().to_string()
        };
        let (settings, body) = parse(&fenced("markdown")).unwrap();
        assert_eq!(settings.model.as_deref(), Some("haiku"));
        assert_eq!(
            settings.allow.as_deref(),
            Some(&["plete.read".to_string(), "pr.review".to_string()][..])
        );
        assert_eq!(settings.wake.as_deref(), Some("15m"));
        assert_eq!(settings.budget_mode.as_deref(), Some("off"));
        assert_eq!(
            settings.rotate,
            Some(Rotate {
                turns: Some(200),
                hours: Some(6)
            })
        );
        assert!(body.contains("notes/STATE.md"));
        let config: crate::config::Config = toml::from_str(&fenced("toml")).unwrap();
        let rule = &config.assistant.rules[0];
        assert_eq!(
            rule.action,
            crate::config::RuleAction::Slug("pr-reviewer".into())
        );
        assert_eq!(rule.authors, ["dependabot[bot]"]);
        assert_eq!(rule.reasons, ["review_requested"]);
    }

    /// plete installs no standing-agent profile: only `default` and
    /// `planner` ship, and a fresh home has none of the user's.
    #[test]
    fn plete_ships_no_standing_agent_profile() {
        let (_dir, app) = app();
        let (listed, broken) = list(&app, None);
        assert!(broken.is_empty());
        let mut names: Vec<_> = listed.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["default", "planner"]);
        assert!(listed.iter().all(|p| p.settings.wake.is_none()));
        assert!(listed.iter().all(|p| p.settings.rotate.is_none()));
        assert!(!app.home.join("agents").exists());
    }
}
