//! `plete agents …`: agent profiles from the command line.
//!
//! `new` prints the profile's path, and only that, on stdout; everything
//! else plete has to say goes to stderr.

use anyhow::{bail, Context, Result};

use crate::agent;
use crate::context::App;
use crate::profiles::{self, Profile, Source};
use crate::projects;

/// A project named on the command line, which must exist.
fn checked_project<'a>(app: &App, project: Option<&'a str>) -> Result<Option<&'a str>> {
    if let Some(name) = project {
        projects::load(app, name)?;
    }
    Ok(project)
}

pub fn ls(app: &App, project: Option<&str>, json: bool) -> Result<()> {
    let project = checked_project(app, project)?;
    let (profiles, broken) = profiles::list(app, project);
    if json {
        let mut rows: Vec<serde_json::Value> = profiles
            .iter()
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "source": p.source.label(),
                    "path": p.source.path(),
                    "description": p.settings.description,
                    "color": p.settings.color,
                    "reads_everything": reads_everything(p),
                    "shadows_builtin": shadows(p),
                })
            })
            .collect();
        rows.extend(broken.iter().map(|b| {
            serde_json::json!({
                "name": b.name,
                "path": b.path,
                "error": format!("{:#}", b.error),
            })
        }));
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    println!(
        "{:<20} {:<16} {:<9} DESCRIPTION",
        "PROFILE", "FROM", "COLOR"
    );
    for p in &profiles {
        let from = match shadows(p) {
            true => format!("{} (over built-in)", p.source.label()),
            false => p.source.label(),
        };
        println!(
            "{:<20} {:<16} {:<9} {}",
            p.name,
            from,
            color_label(p),
            description_cell(p)
        );
    }
    for b in &broken {
        println!(
            "{:<20} {:<16} {:<9} (broken: {:#})",
            b.name, "-", "-", b.error
        );
    }
    Ok(())
}

/// Whether the profile's `allow` names `plete.read`, so a task made from it
/// reads every task, report, PR and project (as far as its parent holds it).
fn reads_everything(p: &Profile) -> bool {
    p.settings
        .allow
        .as_ref()
        .is_some_and(|allow| allow.iter().any(|name| name.trim() == "plete.read"))
}

/// The warning for a profile that sets `wake` while `plete watch` is not
/// running.
fn wake_warning(app: &App, p: &Profile) -> Option<String> {
    p.settings.wake.as_ref()?;
    crate::watch::watcher_warning(app, "wake-ups")
}

/// What `plete agents ls` says of a profile: its description, then a
/// marker when it reads everything.
fn description_cell(p: &Profile) -> String {
    let description = p.settings.description.as_deref().unwrap_or("-");
    match reads_everything(p) {
        true => format!("{description} [reads everything]"),
        false => description.to_string(),
    }
}

/// The colour a profile's tag has: what its file sets, else what plete
/// gives it (`(auto)` for one picked from its name).
fn color_label(p: &Profile) -> String {
    match (&p.settings.color, p.name.as_str()) {
        (Some(color), _) => color.clone(),
        (None, "planner" | "default") => "(built-in)".into(),
        (None, _) => "(auto)".into(),
    }
}

/// Whether `p` is a file of the user's or a project's over a built-in.
fn shadows(p: &Profile) -> bool {
    p.source != Source::Builtin && profiles::is_builtin(&p.name)
}

pub fn show(app: &App, name: &str, project: Option<&str>) -> Result<()> {
    let project = checked_project(app, project)?;
    let profile = profiles::find(app, name, project)?;
    match profile.source.path() {
        Some(path) => eprintln!(
            "plete: profile {name}: {}, {} (env values and inline MCP servers hidden; \
             `plete agents edit {name}` opens the file)",
            profile.source.label(),
            path.display()
        ),
        None => eprintln!(
            "plete: profile {name}: built-in; `plete agents new {name} --from {name}` \
             makes a copy of your own to edit"
        ),
    }
    if let Some(line) = wake_warning(app, &profile) {
        eprintln!("{line}");
    }
    if reads_everything(&profile) {
        eprintln!(
            "plete: reads everything: its allow names plete.read (read-only, across all tasks)"
        );
    }
    if profile.settings.color.is_none() {
        eprintln!("plete: tag colour: {}", color_label(&profile));
    }
    // Any agent may ask, so what may be secret is not printed.
    let settings = toml::to_string(&profiles::redacted(&profile.settings))?;
    println!("+++\n{settings}+++");
    if !profile.body.is_empty() {
        println!("{}", profile.body);
    }
    Ok(())
}

pub fn new(app: &App, name: &str, from: Option<&str>, project: Option<&str>) -> Result<()> {
    profiles::check_name(name)?;
    let project = checked_project(app, project)?;
    let path = profiles::new_path(app, name, project);
    // In either home (or, for a project's, in the project): a new file
    // there would not be the one read.
    let existing = match project {
        Some(p) => profiles::file_of(app, name, project)
            .filter(|f| f.starts_with(profiles::project_dir(app, p))),
        None => profiles::file_of(app, name, None),
    };
    if let Some(existing) = existing {
        bail!(
            "profile {name} exists already at {}; `plete agents edit {name}` opens it",
            existing.display()
        );
    }
    let from = from
        .map(|from| profiles::find(app, from, project))
        .transpose()?;
    let text = profiles::starter(name, from.as_ref())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    // Never over a file, or through a link, made meanwhile.
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .with_context(|| format!("write {}", path.display()))?;
    if profiles::is_builtin(name) {
        eprintln!("plete: profile {name} now shadows the built-in one");
    }
    println!("{}", path.display());
    Ok(())
}

pub fn edit(app: &App, name: &str, project: Option<&str>) -> Result<()> {
    profiles::check_name(name)?;
    let project = checked_project(app, project)?;
    let profile = profiles::find(app, name, project).or_else(|e| {
        // A file that does not read is still the one to edit.
        match profiles::file_of(app, name, project) {
            Some(path) => Ok(Profile {
                name: name.to_string(),
                source: Source::User(path),
                settings: Default::default(),
                body: String::new(),
            }),
            None => Err(e),
        }
    })?;
    let Some(path) = profile.source.path() else {
        bail!(
            "profile {name} is built in; `plete agents new {name} --from {name}` makes a copy \
             of your own to edit"
        );
    };
    let argv = agent::editor_argv(&app.config)?;
    let dir = path.parent().unwrap_or(path);
    let code = agent::run_in(&argv, dir, &[path.display().to_string()])?;
    if code != 0 {
        bail!("the editor exited with status {code}");
    }
    if let Err(e) = profiles::find(app, name, project) {
        eprintln!("plete: warning: profile {name} does not read now: {e:#}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(text: &str) -> Profile {
        let (settings, body) = profiles::parse(text).unwrap();
        Profile {
            name: "watcher".into(),
            source: Source::Builtin,
            settings,
            body,
        }
    }

    #[test]
    fn a_profile_that_allows_plete_read_is_marked_as_reading_everything() {
        let reader = profile(
            "+++\ndescription = \"reviews\"\nallow = [\"plete.read\", \"pr.review\"]\n+++\n",
        );
        assert!(reads_everything(&reader));
        assert_eq!(description_cell(&reader), "reviews [reads everything]");
        let plain = profile("+++\ndescription = \"plans\"\nallow = [\"task.create\"]\n+++\n");
        assert!(!reads_everything(&plain));
        assert_eq!(description_cell(&plain), "plans");
        let none = profile("+++\n+++\n");
        assert!(!reads_everything(&none));
        assert_eq!(description_cell(&none), "-");
    }
}
