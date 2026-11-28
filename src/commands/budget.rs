//! `plete budget`: what plete itself runs for budgets, hidden.

use anyhow::Result;

use crate::cli::BudgetCommands;
use crate::context::App;
use crate::manager::classifier;
use crate::tasks;

pub fn run(app: &App, command: BudgetCommands) -> Result<()> {
    match command {
        BudgetCommands::Classify { task, level, apply } => {
            let level = level.parse()?;
            match apply {
                true => classifier::apply(app, &tasks::find(app, &task)?, level),
                false => {
                    println!("{}", classify(app, &task, level)?);
                    Ok(())
                }
            }
        }
    }
}

/// Build the bundle for `task` crossing `level`%, ask the classifier and
/// return its answer as JSON. Applies nothing: the result of a dry run.
fn classify(app: &App, key: &str, level: u8) -> Result<serde_json::Value> {
    let task = tasks::find(app, key)?;
    let row = app.db.budget(&task.id)?.unwrap_or_default();
    let consulted = classifier::consult(app, &task, level, &row)?;
    let decision = &consulted.decision;
    let grow = match decision.by {
        Some(by) => Some(classifier::plus_label(classifier::clamp_grow(
            by,
            &consulted.bounds,
        )?)),
        None => None,
    };
    Ok(serde_json::json!({
        "level": level,
        "decision": decision.kind.as_str(),
        "by": decision.by.map(classifier::plus_label),
        "clamped": grow,
        "reason": decision.reason,
        "model": consulted.model,
        "input_bytes": consulted.input_bytes,
        "duration_ms": consulted.duration_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::db::tasks::{RunState, TaskKind, TaskRecord, TaskState};
    use crate::db::Database;
    use std::os::unix::fs::PermissionsExt;

    fn lab(script: &str) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let mut app = App {
            config: config::load_or_create(&home).unwrap(),
            db: Database::open(&config::index_path(&home)).unwrap(),
            new_home: None,
            home: home.clone(),
        };
        let root = crate::manager::root(&app).unwrap();
        app.db
            .insert_task(&TaskRecord {
                id: "m".into(),
                slug: "m".into(),
                name: "m".into(),
                project: None,
                kind: TaskKind::Work,
                state: TaskState::Active,
                created_at: 0,
                last_activity: 0,
                parent_id: Some(root.id),
                placement: crate::placement::for_new(),
                run_state: RunState::Run,
                run_state_by: None,
                max_children: None,
            })
            .unwrap();
        app.db.set_budget_max("m", Some(3600), None).unwrap();
        // A fake command: the script reads the prompt and prints `script`.
        let path = home.join("fake.sh");
        std::fs::write(&path, format!("#!/bin/sh\ncat > /dev/null\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        app.config.budget.classifier_command = Some(path.to_string_lossy().to_string());
        (dir, app)
    }

    #[test]
    fn classify_runs_the_pipeline_with_a_fake_command_and_applies_nothing() {
        let (_dir, app) = lab(r#"echo '{"decision":"grow","by":"+5m","reason":"progress"}'"#);
        let said = classify(&app, "m", 80).unwrap();
        assert_eq!(said["decision"], "grow");
        assert_eq!(said["by"], "+5m");
        // Raised to the minimum step.
        assert_eq!(said["clamped"], "+10m");
        assert_eq!(said["reason"], "progress");
        assert_eq!(said["level"], 80);
        assert_eq!(said["model"], "haiku");
        assert!(said["input_bytes"].as_u64().unwrap() > 100);
        // Nothing was applied.
        let row = app.db.budget("m").unwrap().unwrap();
        assert_eq!(
            (row.max_secs, row.grows, row.last_decision),
            (Some(3600), 0, None)
        );
    }

    #[test]
    fn classify_fails_on_an_answer_that_is_not_a_decision() {
        for script in ["echo sure thing", "exit 2", "true"] {
            let (_dir, app) = lab(script);
            assert!(classify(&app, "m", 100).is_err(), "{script}");
        }
        let (_dir, app) = lab(r#"echo '{"decision":"stop","reason":"loop"}'"#);
        assert!(classify(&app, "nope", 80).is_err());
        let said = classify(&app, "m", 100).unwrap();
        assert_eq!(
            (said["decision"].as_str(), said["clamped"].is_null()),
            (Some("stop"), true)
        );
    }
}
