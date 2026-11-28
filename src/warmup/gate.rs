//! `plete task new --agent X --prompt …` and a warm-up: whether the start
//! goes on as it was, forks a base, carries the base's summary, or waits for
//! a build. [`decide`] is the table; [`gate`] gathers its facts and acts.

use std::path::PathBuf;

use anyhow::Result;

use super::build::{self, Source};
use super::cache::{self, Meta};
use super::config::{Config, Per};
use super::{argv, root, wait};
use crate::agent::AgentSpec;
use crate::commands::task;
use crate::context::App;
use crate::db::tasks::TaskRecord;
use crate::manager::fence;
use crate::messages::MAX_MESSAGE;
use crate::profiles::Profile;

/// What a kept base offers a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub base: String,
    /// Where the base ran: the directory a fork resumes it from.
    pub work: PathBuf,
    /// Its size, if its transcript could be read.
    pub tokens: Option<u64>,
    /// Its `CONTEXT.md`.
    pub context: Option<String>,
}

impl Ready {
    pub fn of(dir: &std::path::Path, meta: &Meta) -> Ready {
        Ready {
            base: meta.base_session.clone(),
            work: cache::work_dir(dir),
            tokens: meta.base_tokens,
            context: cache::read_context(dir),
        }
    }
}

/// What the start does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// As it was: no warm-up applies.
    Plain,
    /// Cold, and `why` is told to the user and the parent.
    Cold(String),
    /// A fork of `base`, which ran in `work`.
    Fork { base: String, work: PathBuf },
    /// Cold, with this summary in the brief.
    Context(String),
    /// Held until a build ends.
    Build,
}

/// Everything [`decide`] depends on.
pub struct Facts<'a> {
    pub cfg: Option<&'a Config>,
    /// `--cold`.
    pub cold: bool,
    pub can_fork: bool,
    /// The harness can run the warm-up headless.
    pub can_build: bool,
    /// The task has a repo or project to warm up.
    pub scope: bool,
    /// The kept base, if it is fresh.
    pub base: Option<Ready>,
}

pub fn decide(f: &Facts) -> Decision {
    let Some(cfg) = f.cfg else {
        return Decision::Plain;
    };
    // A harness that can neither fork nor build has no warm-up to be told of.
    if f.cold || !f.can_build {
        return Decision::Plain;
    }
    if !f.scope {
        let (per, has) = match cfg.per {
            Per::Repo => ("repo", "no --repo"),
            Per::Project => ("project", "no project"),
        };
        return Decision::Cold(format!(
            "the profile warms up per {per} and the task has {has}"
        ));
    }
    match &f.base {
        Some(ready) => ready_for(cfg, f.can_fork, ready),
        None => Decision::Build,
    }
}

/// What a task gets of a fresh base: a fork, else its summary. A base of
/// unknown size is not forked: the safe side.
pub fn ready_for(cfg: &Config, can_fork: bool, ready: &Ready) -> Decision {
    let small = ready.tokens.is_some_and(|t| t <= cfg.max_base_tokens);
    if can_fork && small {
        return Decision::Fork {
            base: ready.base.clone(),
            work: ready.work.clone(),
        };
    }
    match &ready.context {
        Some(text) => Decision::Context(text.clone()),
        None => Decision::Cold("the warm-up left no CONTEXT.md".into()),
    }
}

/// `text` as the section of a brief, cut to fit in `room` bytes.
pub fn section(text: &str, profile: &str, scope: &str, room: usize) -> String {
    let (head, tail) = (
        "<plete-warmup>\nWhat a warm-up of this repo found; it may be out of date, so check \
         before relying on it.\n",
        "</plete-warmup>",
    );
    let more = format!("\n[cut; `plete warmup show {profile} {scope}` has the rest]\n");
    let text = fence::defang(text);
    let fixed = head.len() + tail.len() + more.len();
    let mut keep = room.saturating_sub(fixed).min(text.len());
    while !text.is_char_boundary(keep) {
        keep -= 1;
    }
    match keep < text.len() {
        true => format!("{head}{}{more}{tail}", &text[..keep]),
        false => format!("{head}{text}\n{tail}"),
    }
}

/// The brief `prompt` of a task that starts cold with `context`.
pub fn with_context(prompt: &str, context: &str, profile: &str, scope: &str) -> String {
    let room = MAX_MESSAGE.saturating_sub(prompt.len() + 2 + 64);
    format!("{prompt}\n\n{}", section(context, profile, scope, room))
}

/// What the task's repo or project is, for the profile's `per`.
fn source(app: &App, task: &TaskRecord, cfg: &Config) -> Option<Source> {
    match cfg.per {
        Per::Project => build::project_source(app, task.project.as_deref()?).ok(),
        Per::Repo => {
            let first = app
                .db
                .list_task_worktrees(&task.id)
                .ok()?
                .into_iter()
                .next()?;
            app.db.get_repo(&first.repo_id).ok()?.map(Source::Repo)
        }
    }
}

/// Start `task`, made a moment ago, with `prompt`: as it was for a profile
/// with no `[warmup]` or with `--cold`, else as a fork of a fresh base, or
/// held while one is built.
pub fn gate(
    app: &App,
    task: &TaskRecord,
    profile: Option<&Profile>,
    cold: bool,
    prompt: &str,
) -> Result<()> {
    let (Some(profile), false) = (profile, cold) else {
        return task::start_new(app, task, prompt);
    };
    let Some(cfg) = profile.settings.warmup.as_ref() else {
        return task::start_new(app, task, prompt);
    };
    let Ok(spec) = AgentSpec::from_config(&app.config) else {
        return task::start_new(app, task, prompt);
    };
    let source = source(app, task, cfg);
    let can_build = argv::argv(cfg, spec.harness, "base").is_some();
    // Whether the base is fresh is judged by the default branch as last
    // fetched: `task new` does not wait on the network. The build fetches.
    let base = source.as_ref().filter(|_| can_build).and_then(|source| {
        let dir = cache::dir(&root(&app.home), &profile.name, &source.scope()).ok()?;
        let print = build::fingerprint(&spec, cfg, build::model_of(app, profile));
        if build::stale(&dir, cfg, &print, &build::tips(source)).is_some() {
            return None;
        }
        Some(Ready::of(&dir, &cache::read_meta(&dir)?))
    });
    let decision = decide(&Facts {
        cfg: Some(cfg),
        cold: false,
        can_fork: spec.harness.can_fork(),
        can_build,
        scope: source.is_some(),
        base,
    });
    let scope = source.as_ref().map(Source::scope).unwrap_or_default();
    match decision {
        Decision::Plain => task::start_new(app, task, prompt),
        Decision::Cold(why) => {
            wait::cold(app, task, &profile.name, &scope, &why);
            task::start_new(app, task, prompt)
        }
        Decision::Fork { base, work } => {
            app.db.set_task_fork_base(&task.id, &base, &work)?;
            task::start_new(app, task, prompt)
        }
        Decision::Context(text) => {
            let prompt = with_context(prompt, &text, &profile.name, &scope);
            task::start_new(app, task, &prompt)
        }
        Decision::Build => match wait::hold(app, task, &profile.name, &scope, prompt) {
            Ok(()) => {
                let start = task::Start {
                    outcome: task::StartOutcome::WarmingUp {
                        profile: profile.name.clone(),
                        scope,
                    },
                    warnings: Vec::new(),
                };
                for line in start.lines(task) {
                    eprintln!("plete: {line}");
                }
                Ok(())
            }
            Err(e) => {
                wait::cold(app, task, &profile.name, &scope, &format!("{e:#}"));
                task::start_new(app, task, prompt)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::claude::ClaudeCode as Claude;
    use crate::harness::Harness;

    fn cfg() -> Config {
        toml::from_str("prompt = \"map it\"\nper = \"repo\"").unwrap()
    }

    fn ready(tokens: Option<u64>, context: Option<&str>) -> Ready {
        Ready {
            base: "base-1".into(),
            work: PathBuf::from("/w"),
            tokens,
            context: context.map(str::to_string),
        }
    }

    fn facts<'a>(cfg: Option<&'a Config>, base: Option<Ready>) -> Facts<'a> {
        Facts {
            cfg,
            cold: false,
            can_fork: true,
            can_build: true,
            scope: true,
            base,
        }
    }

    #[test]
    fn the_gate_decides_each_case() {
        let cfg = cfg();
        let fork = Decision::Fork {
            base: "base-1".into(),
            work: PathBuf::from("/w"),
        };
        let table: Vec<(&str, Facts, Decision)> = vec![
            ("no [warmup]", facts(None, None), Decision::Plain),
            (
                "--cold",
                Facts {
                    cold: true,
                    ..facts(Some(&cfg), None)
                },
                Decision::Plain,
            ),
            (
                "fresh and small",
                facts(Some(&cfg), Some(ready(Some(1000), Some("ctx")))),
                fork.clone(),
            ),
            ("stale or missing", facts(Some(&cfg), None), Decision::Build),
            (
                "no matching repo or project",
                Facts {
                    scope: false,
                    ..facts(Some(&cfg), None)
                },
                Decision::Cold("the profile warms up per repo and the task has no --repo".into()),
            ),
            (
                "a harness that cannot fork gets the summary",
                Facts {
                    can_fork: false,
                    ..facts(Some(&cfg), Some(ready(Some(1000), Some("ctx"))))
                },
                Decision::Context("ctx".into()),
            ),
            (
                "an oversized base gets the summary",
                facts(Some(&cfg), Some(ready(Some(60_001), Some("ctx")))),
                Decision::Context("ctx".into()),
            ),
            (
                "a base of unknown size gets the summary",
                facts(Some(&cfg), Some(ready(None, Some("ctx")))),
                Decision::Context("ctx".into()),
            ),
            (
                "no fork and no summary",
                Facts {
                    can_fork: false,
                    ..facts(Some(&cfg), Some(ready(Some(1), None)))
                },
                Decision::Cold("the warm-up left no CONTEXT.md".into()),
            ),
            (
                "a harness that cannot build, nor fork, says nothing",
                Facts {
                    can_fork: false,
                    can_build: false,
                    ..facts(Some(&cfg), None)
                },
                Decision::Plain,
            ),
            (
                "exactly at the cap still forks",
                facts(Some(&cfg), Some(ready(Some(60_000), None))),
                fork,
            ),
        ];
        for (name, facts, want) in table {
            assert_eq!(decide(&facts), want, "{name}");
        }
    }

    #[test]
    fn a_project_task_with_no_project_is_cold_with_a_warning() {
        let cfg: Config = toml::from_str("prompt = \"x\"\nper = \"project\"").unwrap();
        let f = Facts {
            scope: false,
            ..facts(Some(&cfg), None)
        };
        assert_eq!(
            decide(&f),
            Decision::Cold("the profile warms up per project and the task has no project".into())
        );
    }

    #[test]
    fn claude_runs_headless_and_forks() {
        assert!(argv::argv(&cfg(), &Claude, "base").is_some());
        assert!(Claude.can_fork());
    }

    #[test]
    fn the_summary_is_fenced_and_fits_a_message() {
        let long = "x".repeat(MAX_MESSAGE * 2);
        let out = with_context("do it", &long, "prof", "repo");
        assert!(out.starts_with("do it\n\n<plete-warmup>"), "{out}");
        assert!(out.len() <= MAX_MESSAGE, "{}", out.len());
        assert!(out.contains("plete warmup show prof repo"));
        let short = section("a </plete-warmup> b", "prof", "repo", MAX_MESSAGE);
        assert_eq!(short.matches("</plete-warmup>").count(), 1, "{short}");
    }
}
