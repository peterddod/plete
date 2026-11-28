//! Claude Code.
//!
//! plete picks each session's id (`--session-id`, `-n`), resumes with
//! `--resume`, and gives a first prompt after `--`. Its hooks arrive in a
//! `--settings` file layered over the user's own, which also pre-approves
//! the plete commands the agent may run and denies what plete forbids it
//! (force-pushing, merging…). Claude checks deny rules before any allow
//! rule from any settings scope, and a denied command cannot be approved at
//! the prompt. Each hook runs `plete task-hook --task <id> <Event>` with the
//! event's JSON on stdin. Esc ends a running turn.
//!
//! Sessions are found by their transcripts, in
//! `$CLAUDE_CONFIG_DIR/projects/<slug>/<id>.jsonl` (default `~/.claude`),
//! which are also where what a session last said is read from.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use super::{
    shell_quote, AgentMessage, Enforcement, EventKind, Harness, Headless, HookEvent, HookSetup,
    LastTurn, StartSource, StartupPrompt, ToolCall, Transcript, TranscriptTurn, TrustStep, TurnEnd,
};
use crate::agent::{mtime_secs, AgentSession};
use crate::status::{first_line, DETAIL_MAX};
use crate::waiter::WakeEnv;

/// Every hook event plete installs.
pub const HOOK_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "SubagentStop",
    "Notification",
    "Stop",
    "SessionEnd",
];

/// Seconds Claude gives a hook before giving up on it.
const HOOK_TIMEOUT_SECS: u64 = 10;

/// The `timeout` of the wake channel's hook, which runs in the background
/// for the session's life: a day. Should Claude end it at this, its lock
/// goes with it and what it was posting is recovered, so delivery falls
/// back to the Stop hand-over and typing, as without one.
pub const WAKE_TIMEOUT_SECS: u64 = 86_400;

/// The trust prompt Claude shows once for a folder not under one already
/// trusted, before any hook runs:
///
/// ```text
///  Quick safety check: Is this a project you created or one you trust? …
///  ❯ No, exit
///    Yes, I trust this folder
///  Enter to confirm · Esc to cancel
/// ```
///
/// "No" is selected first, so Enter alone exits.
const TRUST_QUESTION: &str = "Is this a project you created or one you trust?";
const TRUST_YES: &str = "Yes, I trust this folder";
const TRUST_NO: &str = "No, exit";
/// The file Claude Code reads its instructions from.
pub const INSTRUCTIONS_FILE: &str = "CLAUDE.md";

/// A `CLAUDE.md` that reads `AGENTS.md`: Claude Code reads the import as if
/// the file were inlined.
pub const IMPORT_AGENTS_MD: &str = "@AGENTS.md\n";

/// What marks the selected option.
const CURSOR: char = '❯';

/// The tools by which Claude shows the user a dialog: a question, with a
/// field to type another answer, and the plan to approve, with one for
/// feedback.
const DIALOG_TOOLS: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

#[derive(Debug)]
pub struct ClaudeCode;

impl Harness for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn default_command(&self) -> Option<&'static str> {
        Some("claude")
    }

    fn runs_program(&self, program: &str) -> bool {
        program == "claude" || program.starts_with("claude-")
    }

    fn tested_version(&self) -> Option<&'static str> {
        Some("2.1.296")
    }

    fn new_session_args(&self, id: &str, name: &str) -> Option<Vec<String>> {
        Some(vec![
            "--session-id".to_string(),
            id.to_string(),
            "-n".to_string(),
            name.to_string(),
        ])
    }

    fn resume_args(&self, id: &str) -> Option<Vec<String>> {
        Some(vec!["--resume".to_string(), id.to_string()])
    }

    fn fork_args(&self, base_id: &str, new_id: &str, name: &str) -> Option<Vec<String>> {
        Some(
            [
                "--resume",
                base_id,
                "--fork-session",
                "--session-id",
                new_id,
                "-n",
                name,
            ]
            .map(String::from)
            .to_vec(),
        )
    }

    fn headless_args(&self, prompt: &str, opts: &Headless) -> Option<Vec<String>> {
        let mut args = vec![
            "-p".to_string(),
            prompt.to_string(),
            "--max-turns".to_string(),
            opts.max_turns.to_string(),
        ];
        // One comma-joined value each: the flags take a list, which would
        // otherwise swallow what follows.
        for (flag, tools) in [
            ("--allowedTools", opts.allow),
            ("--disallowedTools", opts.deny),
        ] {
            if !tools.is_empty() {
                args.push(flag.to_string());
                args.push(tools.join(","));
            }
        }
        Some(args)
    }

    fn add_dir_args(&self, path: &Path) -> Option<Vec<String>> {
        Some(vec!["--add-dir".to_string(), path.display().to_string()])
    }

    fn edit_rules(&self, path: &Path) -> Vec<String> {
        let path = path.display().to_string();
        // A rule's own syntax would misread these; no rule rather than a
        // wrong one.
        if path.contains(['(', ')', '*', '?', '[', ']', '{', '}']) {
            return Vec::new();
        }
        // `//` makes a rule's path absolute.
        vec![format!("Edit(/{path}/**)")]
    }

    /// `--` first, so a prompt that starts with a dash is a prompt, not a
    /// flag.
    fn mcp_args(&self, path: &Path) -> Option<Vec<String>> {
        Some(vec!["--mcp-config".to_string(), path.display().to_string()])
    }

    fn prompt_args(&self, prompt: &str) -> Option<Vec<String>> {
        Some(vec!["--".to_string(), prompt.to_string()])
    }

    fn hook_args(&self, hooks: &HookSetup) -> Option<Vec<String>> {
        Some(vec!["--settings".to_string(), settings_json(hooks)])
    }

    /// `--settings` takes a file's path as well as the JSON itself.
    fn hook_file(&self, hooks: &HookSetup, path: &Path) -> Option<(String, Vec<String>)> {
        let args = vec![
            "--settings".to_string(),
            path.to_string_lossy().into_owned(),
        ];
        Some((settings_json(hooks), args))
    }

    fn enforcement(&self) -> Enforcement {
        Enforcement::Rules
    }

    /// Esc ends the turn, and at a permission prompt refuses the tool call.
    fn interrupt_keys(&self) -> Option<&'static [&'static str]> {
        Some(&["Escape"])
    }

    fn parse_hook(&self, event: &str, raw: &str) -> Result<HookEvent> {
        let input: HookInput = serde_json::from_str(raw).context("parse the hook input")?;
        let name = match event {
            "" => input.hook_event_name.clone().unwrap_or_default(),
            named => named.to_string(),
        };
        Ok(HookEvent {
            kind: event_kind(&name, &input),
            name,
            session_id: input.session_id,
            cwd: input.cwd,
            transcript: input.transcript_path.map(PathBuf::from),
        })
    }

    /// Its messaging socket (`CLAUDE_CODE_MESSAGING_SOCKET`), which takes a
    /// peer session's message as a turn when idle and at the next tool call
    /// when busy.
    fn wake_hook(&self) -> bool {
        true
    }

    fn wake_env(&self) -> Option<WakeEnv> {
        wake_env()
    }

    /// Claude reads the Stop hook's `block` decision as "do not stop yet",
    /// and the reason as what to do next.
    fn continue_output(&self, reason: &str) -> Option<String> {
        Some(serde_json::json!({ "decision": "block", "reason": reason }).to_string())
    }

    fn session_context_output(&self, context: &str) -> Option<String> {
        Some(
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": context,
                }
            })
            .to_string(),
        )
    }

    /// UserPromptSubmit runs, and is waited on, before the prompt goes to
    /// the model; its `additionalContext` goes with the prompt as a system
    /// reminder, which the user's screen does not show.
    fn prompt_context_output(&self, event: &str, context: &str) -> Option<String> {
        (event == "UserPromptSubmit").then(|| {
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": context,
                }
            })
            .to_string()
        })
    }

    fn has_session(&self, dir: &Path, id: &str) -> bool {
        session_dir(dir).is_some_and(|d| d.join(format!("{id}.jsonl")).is_file())
    }

    fn sessions(&self, dir: &Path) -> Result<Vec<AgentSession>> {
        sessions(dir)
    }

    /// `to` must exist: Claude names the store by its real path. A session
    /// already at `to` is left alone and not counted.
    fn copy_sessions(&self, from: &Path, to: &Path) -> Result<Vec<AgentSession>> {
        let sessions = self.sessions(from)?;
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(source), Some(dest)) = (session_dir(from), session_dir(to)) else {
            bail!("could not locate the Claude Code config directory");
        };
        std::fs::create_dir_all(&dest).with_context(|| format!("create {}", dest.display()))?;
        let mut copied = Vec::new();
        for session in sessions {
            let name = format!("{}.jsonl", session.id);
            let target = dest.join(&name);
            if target.exists() {
                continue;
            }
            std::fs::copy(source.join(&name), &target)
                .with_context(|| format!("copy session {}", session.id))?;
            copied.push(session);
        }
        Ok(copied)
    }

    /// `to` must exist: Claude names the store by its real path. A session
    /// already at `to` is left alone. Copied under a temporary name and
    /// renamed, so a crash leaves no truncated transcript for the next call
    /// to take as seeded.
    fn seed_session(&self, from: &Path, to: &Path, id: &str) -> Result<()> {
        if !single_component(id) {
            bail!("{id:?} is not a session id");
        }
        let (Some(source), Some(dest)) = (session_dir(from), session_dir(to)) else {
            bail!("could not locate the Claude Code config directory");
        };
        let name = format!("{id}.jsonl");
        let target = dest.join(&name);
        if target.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&dest).with_context(|| format!("create {}", dest.display()))?;
        let partial = dest.join(format!(".{name}.{}.part", std::process::id()));
        let copied = std::fs::copy(source.join(&name), &partial)
            .with_context(|| format!("copy session {id}"))
            .and_then(|_| {
                std::fs::rename(&partial, &target).with_context(|| format!("place session {id}"))
            });
        if copied.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        copied
    }

    fn can_fork(&self) -> bool {
        true
    }

    fn forget_session(&self, dir: &Path, id: &str) {
        let (true, Some(sessions)) = (single_component(id), session_dir(dir)) else {
            return;
        };
        let _ = std::fs::remove_file(sessions.join(format!("{id}.jsonl")));
        // What its subagents left.
        let _ = std::fs::remove_dir_all(sessions.join(id));
    }

    fn transcript_info(&self, dir: &Path, id: &str) -> Option<Transcript> {
        if !single_component(id) {
            return None;
        }
        let path = session_dir(dir)?.join(format!("{id}.jsonl"));
        transcript_info(&path, dir)
    }

    fn last_messages(&self, dir: &Path, id: &str, n: usize) -> Option<Result<LastTurn>> {
        let Some(sessions) = session_dir(dir) else {
            return Some(Err(anyhow::anyhow!(
                "could not locate the Claude Code config directory"
            )));
        };
        Some(last_turn(&sessions.join(format!("{id}.jsonl")), n))
    }

    /// `-p` prints the answer to the prompt on stdin. `--tools ""` removes
    /// every built-in tool, `--strict-mcp-config` (with no `--mcp-config`)
    /// loads no MCP server, `--setting-sources ""` no user, project or local
    /// settings (so none of plete's hooks, which would charge the call to a
    /// task), and the rest no slash commands, saved session or Chrome.
    /// Checked against Claude Code 2.1.327.
    fn classifier_args(&self, model: &str) -> Option<Vec<String>> {
        Some(
            [
                "-p",
                "--model",
                model,
                "--tools",
                "",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--disable-slash-commands",
                "--no-session-persistence",
                "--no-chrome",
            ]
            .map(String::from)
            .to_vec(),
        )
    }

    fn recent_turns(&self, dir: &Path, id: &str, n: usize) -> Option<Result<Vec<TranscriptTurn>>> {
        let Some(sessions) = session_dir(dir) else {
            return Some(Err(anyhow::anyhow!(
                "could not locate the Claude Code config directory"
            )));
        };
        Some(recent_turns(&sessions.join(format!("{id}.jsonl")), n))
    }

    /// Only directory metadata is read, so it is cheap however long the
    /// transcripts are.
    fn latest_activity(&self, dir: &Path) -> Option<i64> {
        let dir = session_dir(dir)?;
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .filter_map(|e| mtime_secs(&e.metadata().ok()?))
            .max()
    }

    fn startup_prompt(&self, pane: &str) -> Option<StartupPrompt> {
        // Joined up, so a question the pane wrapped still matches.
        let flat = pane.split_whitespace().collect::<Vec<_>>().join(" ");
        (flat.contains(TRUST_QUESTION) && flat.contains(TRUST_YES)).then_some(StartupPrompt::Trust)
    }

    /// Down to "Yes", and Enter only once "Yes" is seen selected: Enter on
    /// "No" exits.
    fn accept_trust(&self, pane: &str) -> Option<TrustStep> {
        self.startup_prompt(pane)?;
        match trust_selection(pane)? {
            TRUST_YES => Some(TrustStep::Confirm(vec!["Enter"])),
            TRUST_NO => Some(TrustStep::Select(vec!["Down"])),
            _ => None,
        }
    }

    fn in_dialog(&self, status: &crate::status::SessionStatus) -> bool {
        // Reported only by PreToolUse: no Notification says Claude is
        // asking, or not until the user has left the dialog alone a while.
        // No hook reports the answer either (it is a tool result, not a
        // prompt), so this lasts until the next tool call or the turn's end.
        status.event == "PreToolUse"
            && status.state == crate::status::State::Running
            && status
                .detail
                .as_deref()
                .is_some_and(|tool| DIALOG_TOOLS.contains(&tool))
    }

    fn has_draft(&self, pane: &str) -> bool {
        input_box(pane).is_some_and(|text| {
            !text
                .trim_start()
                .trim_start_matches(CURSOR)
                .trim()
                .is_empty()
        })
    }

    fn instructions_file(&self) -> Option<&'static str> {
        Some(INSTRUCTIONS_FILE)
    }

    fn instructions_import(&self) -> Option<&'static str> {
        Some(IMPORT_AGENTS_MD)
    }
}

/// What the input box shows, with the dimmed placeholder Claude puts in an
/// empty one left out: the lines between the last two rules across the
/// pane. The rule above may carry the session's name (`──── fix-x ─`).
/// `pane` is captured with styles.
fn input_box(pane: &str) -> Option<String> {
    let lines: Vec<String> = pane.lines().map(undimmed).collect();
    let is_rule = |line: &String| {
        let line = line.trim_end();
        line.starts_with("───") && line.ends_with('─')
    };
    let below = lines.iter().rposition(is_rule)?;
    let above = lines[..below].iter().rposition(is_rule)?;
    Some(lines[above + 1..below].join("\n"))
}

/// `line` without its escape sequences, and without the text they dim.
fn undimmed(line: &str) -> String {
    let mut text = String::new();
    let mut dim = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if !dim {
                text.push(c);
            }
            continue;
        }
        // CSI: `ESC [`, parameters, then a final letter; only SGR (`m`)
        // matters here.
        if chars.next() != Some('[') {
            continue;
        }
        let mut params = String::new();
        let end = chars.by_ref().find(|&c| {
            let done = c.is_ascii_alphabetic() || c == '~';
            if !done {
                params.push(c);
            }
            done
        });
        if end != Some('m') {
            continue;
        }
        for param in params.split(';') {
            match param {
                "2" => dim = true,
                "" | "0" | "22" => dim = false,
                _ => {}
            }
        }
    }
    text
}

/// Which trust option the cursor is on: `TRUST_YES` or `TRUST_NO`, and
/// `None` unless exactly one of them is, as on a frame caught mid-redraw.
/// Spacing and a number before the option (`❯ 2. Yes, …`) do not count.
fn trust_selection(pane: &str) -> Option<&'static str> {
    let numbered = |w: &&str| {
        w.strip_suffix('.')
            .is_some_and(|n| n.parse::<u32>().is_ok())
    };
    let mut selected = pane.lines().filter_map(|line| {
        let rest = line.trim_start().strip_prefix(CURSOR)?;
        let text = rest
            .split_whitespace()
            .skip_while(numbered)
            .collect::<Vec<_>>()
            .join(" ");
        [TRUST_YES, TRUST_NO]
            .into_iter()
            .find(|option| text.starts_with(option))
    });
    let first = selected.next()?;
    selected.next().is_none().then_some(first)
}

/// The fields of a Claude Code hook payload that plete reads; every event
/// sends a different subset.
#[derive(Debug, Default, Deserialize)]
struct HookInput {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    hook_event_name: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    notification_type: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    /// SessionEnd's: why it ended (`clear`, `logout`, `prompt_input_exit`…).
    #[serde(default)]
    reason: Option<String>,
    /// The session's transcript file.
    #[serde(default)]
    transcript_path: Option<String>,
    /// Set when the hook fires inside a subagent.
    #[serde(default)]
    agent_id: Option<String>,
}

fn event_kind(event: &str, input: &HookInput) -> Option<EventKind> {
    Some(match event {
        "SessionStart" => EventKind::SessionStarted(match input.source.as_deref() {
            Some("startup") | None => StartSource::Startup,
            Some("resume") => StartSource::Resume,
            Some("clear") => StartSource::Clear,
            Some("compact") => StartSource::Compact,
            Some(_) => StartSource::Other,
        }),
        "UserPromptSubmit" => EventKind::Working(
            input
                .prompt
                .as_deref()
                .and_then(|p| first_line(p, DETAIL_MAX)),
        ),
        // A subagent's, which may run on in the background after the turn
        // that started it has ended.
        "PreToolUse" if input.agent_id.is_some() => EventKind::Subagent,
        "PreToolUse" => EventKind::Working(input.tool_name.as_deref().map(|tool| match tool {
            "Workflow" => "running workflow".to_string(),
            "Agent" | "Task" => "waiting for subagents".to_string(),
            other => other.to_string(),
        })),
        "SubagentStop" => EventKind::Subagent,
        "Notification" if is_idle_prompt(input) => EventKind::Idle,
        "Notification" if asks_the_user(input) => EventKind::NeedsInput(
            input
                .message
                .as_deref()
                .and_then(|m| first_line(m, DETAIL_MAX)),
        ),
        "Stop" => EventKind::Stopped,
        "SessionEnd" => EventKind::Ended {
            cleared: input.reason.as_deref() == Some("clear"),
        },
        _ => return None,
    })
}

/// Claude nags with a notification after a minute of waiting at an empty
/// prompt; that is idleness, not a question for the user. A turn the user
/// interrupts ends with no Stop, so this is what types in anything queued.
fn is_idle_prompt(input: &HookInput) -> bool {
    input.notification_type.as_deref() == Some("idle_prompt")
        || input
            .message
            .as_deref()
            .is_some_and(|m| m.contains("waiting for your input"))
}

/// A notification that leaves Claude stuck until the user answers: a
/// permission prompt or an MCP elicitation, or an untyped one from a
/// Claude too old to say. Others (`auth_success`…) are only news.
fn asks_the_user(input: &HookInput) -> bool {
    matches!(
        input.notification_type.as_deref(),
        None | Some("permission_prompt") | Some("elicitation_dialog")
    )
}

/// The `--settings` JSON: a hook per event running `plete task-hook` for the
/// task, with `wake` a second at session start running `plete inbox watch`
/// in the background (`async`, so the session does not wait on it),
/// permission to run the commands `allow` names, as `Bash(…)` rules, and,
/// when there are any, `Bash(…)` rules denying those `deny` names, each
/// followed by the `extra_allow` and `extra_deny` rules as written; with
/// `environment`, the auto-mode classifier's `autoMode.environment` too.
/// `plete` (and `jeet`, its old name) runs outside Claude's sandbox, should the user turn it on: plete
/// knows its caller by the processes above it, which a sandbox with its own
/// process ids (bubblewrap's, on Linux) hides, and on every platform it
/// writes under `$PLETE_HOME`, outside the writes a sandbox allows. The
/// cost, documented in the README: Claude decides per Bash command, so
/// what a command chains with `plete` may run unsandboxed too.
fn settings_json(hooks: &HookSetup) -> String {
    let program = shell_quote(&hooks.exe.to_string_lossy());
    let mut groups = serde_json::Map::new();
    for event in HOOK_EVENTS {
        let mut commands = vec![serde_json::json!({
            "type": "command",
            "command": format!("{program} task-hook --task {} {event}", hooks.task_id),
            "timeout": HOOK_TIMEOUT_SECS,
        })];
        if event == "SessionStart" && hooks.wake {
            commands.push(serde_json::json!({
                "type": "command",
                "command": format!("{program} inbox watch --task {}", hooks.task_id),
                "async": true,
                "timeout": WAKE_TIMEOUT_SECS,
            }));
        }
        let mut group = serde_json::json!({ "hooks": commands });
        if event == "PreToolUse" {
            group["matcher"] = serde_json::json!("*");
        }
        groups.insert(event.to_string(), serde_json::json!([group]));
    }
    let allow: Vec<String> = hooks
        .allow
        .iter()
        .flat_map(|command| allow_rules(command))
        .chain(hooks.extra_allow.iter().cloned())
        .collect();
    let mut permissions = serde_json::json!({ "allow": allow });
    let deny: Vec<String> = hooks
        .deny
        .iter()
        .flat_map(|p| deny_rules(p))
        .chain(hooks.extra_deny.iter().cloned())
        .collect();
    if !deny.is_empty() {
        permissions["deny"] = serde_json::json!(deny);
    }
    let mut settings = serde_json::json!({
        "hooks": groups,
        "permissions": permissions,
        "sandbox": { "excludedCommands": ["plete", "jeet"] },
    });
    if let Some(environment) = &hooks.environment {
        // `$defaults` keeps Claude's own entries ahead of ours.
        settings["autoMode"] = serde_json::json!({ "environment": ["$defaults", environment] });
    }
    settings.to_string()
}

/// The `Bash(…)` rules for an allowed command: as `plete …` and, while old
/// task skills still tell agents to type it, as `jeet …`.
fn allow_rules(command: &str) -> Vec<String> {
    let mut rules = vec![format!("Bash({command}:*)")];
    if command == "plete" || command.starts_with("plete ") {
        rules.push(format!("Bash(jeet{}:*)", &command["plete".len()..]));
    }
    rules
}

/// The `Bash(…)` rules for a deny pattern (see [`HookSetup::deny`]). A
/// trailing ` *` lets any further arguments follow; Claude also matches it
/// against the bare command, but only when it is the rule's one `*`, so a
/// pattern with a `*` of its own gets a second rule, for the bare command
/// (`git push * main` and `git push * main *`). A pattern already ending
/// in `*` needs neither.
pub(crate) fn deny_rules(pattern: &str) -> Vec<String> {
    match (pattern.ends_with('*'), pattern.contains('*')) {
        (true, _) => vec![format!("Bash({pattern})")],
        (false, false) => vec![format!("Bash({pattern} *)")],
        (false, true) => vec![format!("Bash({pattern})"), format!("Bash({pattern} *)")],
    }
}

/// Root of Claude Code's per-project session store.
pub(crate) fn projects_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("projects"));
        }
    }
    dirs::home_dir().map(|h| h.join(".claude").join("projects"))
}

/// Claude Code encodes a project path by replacing every non-alphanumeric
/// character with `-`, e.g. `/home/me/.plete/store` -> `-home-me--plete-store`.
pub(crate) fn project_slug(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Whether `id` names one file in a directory: not empty, `.`, `..` or a path.
fn single_component(id: &str) -> bool {
    !id.contains(['/', '\\', '\0']) && !matches!(id, "" | "." | "..")
}

/// Where Claude Code keeps the transcripts of sessions started in `root`.
fn session_dir(root: &Path) -> Option<PathBuf> {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    Some(projects_dir()?.join(project_slug(&canonical)))
}

fn sessions(root: &Path) -> Result<Vec<AgentSession>> {
    let Some(dir) = session_dir(root) else {
        bail!("could not locate the Claude Code config directory");
    };
    if !dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().map(|e| e != "jsonl").unwrap_or(true) {
            continue;
        }
        let id = match path.file_stem() {
            Some(stem) => stem.to_string_lossy().to_string(),
            None => continue,
        };
        let modified = entry
            .metadata()
            .ok()
            .and_then(|m| mtime_secs(&m))
            .unwrap_or(0);
        sessions.push(AgentSession {
            id,
            modified,
            summary: summarise_session(&path),
        });
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
    Ok(sessions)
}

/// The size of the last reply's input and the files read, from the
/// transcript at `path`, whose session ran in `dir`. A reply's blocks are
/// separate records sharing one `usage`, so the last record's is the last
/// reply's. Subagents' records are not the session's own.
fn transcript_info(path: &Path, dir: &Path) -> Option<Transcript> {
    let file = std::fs::File::open(path).ok()?;
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut last_input_tokens = None;
    let mut files_read: Vec<String> = Vec::new();
    // Split as bytes: a line that is not UTF-8 is skipped, not fatal.
    for line in BufReader::new(file).split(b'\n') {
        let Ok(line) = line else {
            break;
        };
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        if record["isSidechain"] == true || record["type"] != "assistant" {
            continue;
        }
        let message = &record["message"];
        let usage = &message["usage"];
        let counted: Vec<u64> = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .filter_map(|k| usage[*k].as_u64())
        .collect();
        // A synthetic or error reply counts nothing; it is not the last
        // real input.
        let total: u64 = counted.iter().sum();
        if total > 0 && message["model"] != "<synthetic>" {
            last_input_tokens = Some(total);
        }
        let Some(blocks) = message["content"].as_array() else {
            continue;
        };
        for block in blocks {
            if block["type"] != "tool_use" || block["name"] != "Read" {
                continue;
            }
            let Some(file) = block["input"]["file_path"].as_str() else {
                continue;
            };
            let path = Path::new(file);
            let shown = path
                .strip_prefix(&root)
                .or_else(|_| path.strip_prefix(dir))
                .unwrap_or(path)
                .display()
                .to_string();
            if !files_read.contains(&shown) {
                files_read.push(shown);
            }
        }
    }
    Some(Transcript {
        last_input_tokens: last_input_tokens?,
        files_read,
    })
}

/// What Claude writes in place of a reply to a turn the user interrupted,
/// with ` for tool use]` when it was at a permission prompt.
const INTERRUPTED: &str = "[Request interrupted by user";

/// User records that are a command typed at the prompt or its output,
/// which start no turn.
const LOCAL_COMMAND: [&str; 5] = [
    "<command-name>",
    "<local-command-",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
];

/// The last `n` replies with text in the transcript at `path`, and how the
/// last turn ended.
///
/// Claude writes each block of a reply (thinking, text, a tool call) as its
/// own record, sharing the reply's `message.id`. A turn that finishes is
/// followed by a `turn_duration` system record; one the user interrupts by
/// a user record saying so; one that fails on the API by a synthetic reply
/// marked `isApiErrorMessage`, with the error as its text. Subagents'
/// records (`isSidechain`) are not the session's own and are skipped.
fn last_turn(path: &Path, n: usize) -> Result<LastTurn> {
    let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    // Transcripts run to many megabytes, so only the last `n` replies are
    // kept, with the id of the one being added to.
    let mut messages: VecDeque<(Option<String>, AgentMessage)> = VecDeque::new();
    let mut end = TurnEnd::Running;
    let mut at = None;
    for line in BufReader::new(file).lines() {
        let line = line.with_context(|| format!("read {}", path.display()))?;
        let Ok(record) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if record["isSidechain"] == true {
            continue;
        }
        let time = record["timestamp"]
            .as_str()
            .and_then(crate::github::parse_timestamp);
        match record["type"].as_str() {
            Some("assistant") if record["isApiErrorMessage"] == true => {
                let text = record_text(&record["message"]["content"]);
                let error = text.strip_prefix("API Error: ").unwrap_or(&text);
                end = TurnEnd::ApiError(error.trim().to_string());
                at = time;
            }
            Some("assistant") => {
                end = match record["message"]["stop_reason"].as_str() {
                    Some("end_turn") => TurnEnd::Finished,
                    _ => TurnEnd::Running,
                };
                at = time;
                let text = record_text(&record["message"]["content"]);
                if text.is_empty() {
                    continue;
                }
                let id = record["message"]["id"].as_str().map(str::to_string);
                match messages.back_mut() {
                    Some((last, message)) if id.is_some() && *last == id => {
                        message.text.push_str("\n\n");
                        message.text.push_str(&text);
                    }
                    _ => {
                        messages.push_back((id, AgentMessage { text, at: time }));
                        if messages.len() > n {
                            messages.pop_front();
                        }
                    }
                }
            }
            Some("user") => {
                if record["isMeta"] == true {
                    continue;
                }
                let content = &record["message"]["content"];
                let text = match content.as_str() {
                    Some(text) => text.to_string(),
                    None => record_text(content),
                };
                if LOCAL_COMMAND.iter().any(|c| text.starts_with(c)) {
                    continue;
                }
                end = match text.starts_with(INTERRUPTED) {
                    true => TurnEnd::Interrupted,
                    false => TurnEnd::Running,
                };
                at = time;
            }
            // A turn ending, unless an error or the user already ended it.
            Some("system")
                if matches!(end, TurnEnd::Running | TurnEnd::Finished)
                    && matches!(
                        record["subtype"].as_str(),
                        Some("turn_duration" | "stop_hook_summary")
                    ) =>
            {
                end = TurnEnd::Finished;
                at = time;
            }
            _ => {}
        }
    }
    Ok(LastTurn {
        messages: messages.into_iter().map(|(_, m)| m).collect(),
        end,
        at,
    })
}

/// What of a tool's input or output is kept.
const TOOL_TEXT_MAX: usize = 500;

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// A user record plete or the harness wrote, not the user: an interrupt
/// notice, or nothing but a system reminder.
fn injected(text: &str) -> bool {
    let text = text.trim();
    text.starts_with(INTERRUPTED)
        || (text.starts_with("<system-reminder>")
            && text.ends_with("</system-reminder>")
            && text.matches("<system-reminder>").count() == 1)
}

/// The last `n` turns of the transcript at `path`: each user prompt and
/// each agent reply with its tool calls, results attached to their calls.
/// Like [`last_turn`], the blocks of one reply (the records sharing a
/// `message.id`) are one turn. A line that is not JSON, or not UTF-8, is
/// skipped.
fn recent_turns(path: &Path, n: usize) -> Result<Vec<TranscriptTurn>> {
    let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    // Only the last `n` are kept: transcripts run to many megabytes.
    let mut turns: VecDeque<TranscriptTurn> = VecDeque::new();
    // The `message.id` of the reply that is the last turn, if it is.
    let mut open: Option<String> = None;
    for line in BufReader::new(file).split(b'\n') {
        let line = line.with_context(|| format!("read {}", path.display()))?;
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        if record["isSidechain"] == true
            || record["isMeta"] == true
            || record["isCompactSummary"] == true
        {
            continue;
        }
        let content = &record["message"]["content"];
        match record["type"].as_str() {
            Some("assistant") => {
                let text = record_text(content);
                let tool_calls: Vec<ToolCall> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "tool_use")
                    .map(|b| ToolCall {
                        id: b["id"].as_str().unwrap_or_default().to_string(),
                        name: b["name"].as_str().unwrap_or("?").to_string(),
                        input_summary: cut(&b["input"].to_string(), TOOL_TEXT_MAX),
                        output_summary: None,
                        is_error: false,
                    })
                    .collect();
                if text.is_empty() && tool_calls.is_empty() {
                    continue;
                }
                let id = record["message"]["id"].as_str().map(str::to_string);
                match turns.back_mut() {
                    Some(turn) if id.is_some() && id == open => {
                        if !text.is_empty() {
                            if !turn.text.is_empty() {
                                turn.text.push_str("\n\n");
                            }
                            turn.text.push_str(&text);
                        }
                        turn.tool_calls.extend(tool_calls);
                    }
                    _ => {
                        turns.push_back(TranscriptTurn {
                            role: "assistant",
                            text,
                            tool_calls,
                        });
                        open = id;
                    }
                }
            }
            Some("user") => {
                // A tool's result belongs to the call that made it.
                let results: Vec<&serde_json::Value> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "tool_result")
                    .collect();
                for result in &results {
                    let id = result["tool_use_id"].as_str().unwrap_or_default();
                    let output = match &result["content"] {
                        serde_json::Value::String(text) => text.clone(),
                        other => record_text(other),
                    };
                    let call = turns
                        .iter_mut()
                        .rev()
                        .flat_map(|t| t.tool_calls.iter_mut())
                        .find(|c| c.id == id);
                    if let Some(call) = call {
                        call.output_summary = Some(cut(&output, TOOL_TEXT_MAX));
                        call.is_error = result["is_error"] == true;
                    }
                }
                if !results.is_empty() {
                    continue;
                }
                let text = match content.as_str() {
                    Some(text) => text.to_string(),
                    None => record_text(content),
                };
                if text.trim().is_empty()
                    || injected(&text)
                    || LOCAL_COMMAND.iter().any(|c| text.starts_with(c))
                {
                    continue;
                }
                turns.push_back(TranscriptTurn {
                    role: "user",
                    text,
                    tool_calls: Vec::new(),
                });
                open = None;
            }
            _ => {}
        }
        while turns.len() > n {
            turns.pop_front();
        }
    }
    Ok(turns.into_iter().collect())
}

/// The text blocks of a record's content, joined.
fn record_text(content: &serde_json::Value) -> String {
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Best-effort first prompt (or recorded summary) plus the transcript length.
fn summarise_session(path: &Path) -> String {
    // Transcripts run to many megabytes, so read them a line at a time, and
    // only as far as the first prompt.
    let Ok(file) = std::fs::File::open(path) else {
        return "(unreadable transcript)".to_string();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| !line.trim().is_empty())
        .find_map(|line| extract_summary(&serde_json::from_str(&line).ok()?))
        .unwrap_or_else(|| "(no prompt recorded)".to_string())
}

fn extract_summary(value: &serde_json::Value) -> Option<String> {
    let record_type = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
    if record_type == "summary" {
        if let Some(text) = value.get("summary").and_then(|s| s.as_str()) {
            return Some(one_line(text));
        }
    }
    if record_type == "user" {
        if let Some(content) = value.pointer("/message/content") {
            if let Some(text) = content.as_str() {
                return Some(one_line(text));
            }
            if let Some(items) = content.as_array() {
                for item in items {
                    if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                        return Some(one_line(text));
                    }
                }
            }
        }
    }
    if let Some(text) = value.get("content").and_then(|c| c.as_str()) {
        return Some(one_line(text));
    }
    None
}

fn one_line(text: &str) -> String {
    let flat: String = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let flat = flat.trim();
    if flat.chars().count() > 120 {
        let truncated: String = flat.chars().take(117).collect();
        format!("{truncated}...")
    } else {
        flat.to_string()
    }
}

/// Where Claude Code's session takes messages from other sessions: a Unix
/// socket, owner-only, that each hook it runs is told of.
const MESSAGING_SOCKET_ENV: &str = "CLAUDE_CODE_MESSAGING_SOCKET";
/// What a sender authenticates with on that socket.
const MESSAGING_TOKEN_ENV: &str = "CLAUDE_CODE_MESSAGING_TOKEN";
/// The Claude Code process the hook runs under.
const CLAUDE_PID_ENV: &str = "CLAUDE_PID";

/// The wake channel of the Claude Code session this runs under, from its
/// hook's environment, which loses the variables, so nothing this starts
/// inherits the token. `None` when one is missing, as for `--bare`, which
/// binds no socket. Called first thing, before anything starts a thread.
pub fn wake_env() -> Option<WakeEnv> {
    let read = |name: &str| {
        let value = std::env::var(name).ok();
        std::env::remove_var(name);
        value
    };
    let (socket, token, pid) = (
        read(MESSAGING_SOCKET_ENV),
        read(MESSAGING_TOKEN_ENV),
        read(CLAUDE_PID_ENV),
    );
    wake_env_of(socket, token, pid)
}

/// [`wake_env`] from the variables' values.
fn wake_env_of(
    socket: Option<String>,
    token: Option<String>,
    pid: Option<String>,
) -> Option<WakeEnv> {
    let socket = socket.filter(|s| !s.trim().is_empty())?;
    let token = token.filter(|t| !t.trim().is_empty())?;
    let claude_pid = pid?.trim().parse().ok().filter(|&p: &u32| p > 1)?;
    Some(WakeEnv {
        socket: PathBuf::from(socket),
        token,
        claude_pid,
        lines: wake_lines,
    })
}

/// What a session posts to another's socket: an `auth` line with the token,
/// then the message, which it takes as a peer's, as a turn of its own when
/// idle and at its next tool call when not.
pub fn wake_lines(token: &str, content: &str) -> Vec<u8> {
    let auth = serde_json::json!({ "type": "auth", "token": token });
    let user = serde_json::json!({
        "type": "user",
        "message": { "role": "user", "content": content },
    });
    format!("{auth}\n{user}\n").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{status_for, SessionStatus, State};

    fn raw_fixture(event: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hooks/claude-code")
            .join(format!("{event}.json"));
        std::fs::read_to_string(path).unwrap()
    }

    fn fixture(event: &str) -> HookInput {
        serde_json::from_str(&raw_fixture(event)).unwrap()
    }

    fn parsed(event: &str, raw: &str) -> HookEvent {
        ClaudeCode.parse_hook(event, raw).unwrap()
    }

    #[test]
    fn a_session_start_says_where_its_transcript_is() {
        let start = parsed("SessionStart", &raw_fixture("SessionStart"));
        assert_eq!(
            start.transcript.as_deref(),
            Some(Path::new(
                "/home/me/.claude/projects/-home-me--jeet-tasks-fix-login/\
                 3f1c2a9e-5b7d-4e61-9a0b-2c4d6e8f0a1b.jsonl"
            ))
        );
        assert!(parsed("Stop", "{}").transcript.is_none());
    }

    #[test]
    fn reading_the_wake_env_removes_it_from_the_process() {
        std::env::set_var(MESSAGING_SOCKET_ENV, "/tmp/cc-socks/42.sock");
        std::env::set_var(MESSAGING_TOKEN_ENV, "ab12");
        std::env::set_var(CLAUDE_PID_ENV, "42");
        let env = wake_env().unwrap();
        assert_eq!(env.token, "ab12");
        for name in [MESSAGING_SOCKET_ENV, MESSAGING_TOKEN_ENV, CLAUDE_PID_ENV] {
            assert!(std::env::var_os(name).is_none(), "{name}");
        }
        assert!(wake_env().is_none());
    }

    #[test]
    fn the_wake_channel_needs_its_socket_token_and_process() {
        let some = |s: &str| Some(s.to_string());
        let env = wake_env_of(some("/tmp/cc-socks/42.sock"), some("ab12"), some("42")).unwrap();
        assert_eq!(env.socket, Path::new("/tmp/cc-socks/42.sock"));
        assert_eq!((env.token.as_str(), env.claude_pid), ("ab12", 42));
        assert!(!format!("{env:?}").contains("ab12"));
        assert!(wake_env_of(None, some("ab12"), some("42")).is_none());
        assert!(wake_env_of(some("/s"), some(" "), some("42")).is_none());
        assert!(wake_env_of(some("/s"), some("ab12"), None).is_none());
        assert!(wake_env_of(some("/s"), some("ab12"), some("init")).is_none());
        assert!(wake_env_of(some("/s"), some("ab12"), some("1")).is_none());
    }

    #[test]
    fn each_event_leaves_the_session_in_its_state() {
        let cases: [(&str, State, Option<&str>); 6] = [
            (
                "SessionStart",
                State::Idle,
                Some(crate::status::STARTED_DETAIL),
            ),
            (
                "UserPromptSubmit",
                State::Running,
                Some("Fix the login page so that the session cookie survives a pa…"),
            ),
            ("PreToolUse", State::Running, Some("Bash")),
            (
                "Notification",
                State::Waiting,
                Some("Claude needs your permission to use Bash"),
            ),
            ("Stop", State::Idle, None),
            ("SessionEnd", State::Ended, None),
        ];
        for (event, state, detail) in cases {
            let status = status_for(&parsed(event, &raw_fixture(event)), 1000).unwrap();
            assert_eq!(status.state, state, "{event}");
            assert_eq!(status.detail.as_deref(), detail, "{event}");
            assert_eq!(status.event, event);
            assert_eq!(status.session_id, "3f1c2a9e-5b7d-4e61-9a0b-2c4d6e8f0a1b");
            assert_eq!(status.at, 1000);
        }
        // A subagent's end says nothing by itself; it only keeps a running
        // session fresh. Every installed event is covered.
        let subagent = parsed("SubagentStop", &raw_fixture("SubagentStop"));
        assert_eq!(subagent.kind, Some(EventKind::Subagent));
        assert!(status_for(&subagent, 1000).is_none());
        let mut covered = cases.map(|c| c.0).to_vec();
        covered.insert(3, "SubagentStop");
        assert_eq!(covered, HOOK_EVENTS);
        // A session /clear ends is over too, though another replaces it.
        let cleared = status_for(
            &parsed("SessionEnd", &raw_fixture("SessionEnd-clear")),
            1000,
        );
        assert_eq!(cleared.unwrap().state, State::Ended);
    }

    #[test]
    fn a_session_ended_by_clear_says_so() {
        for (fixture, cleared) in [("SessionEnd", false), ("SessionEnd-clear", true)] {
            assert_eq!(
                parsed("SessionEnd", &raw_fixture(fixture)).kind,
                Some(EventKind::Ended { cleared }),
                "{fixture}"
            );
        }
    }

    #[test]
    fn the_event_comes_from_the_payload_when_the_hook_names_none() {
        let event = parsed("", &raw_fixture("Stop"));
        assert_eq!(event.name, "Stop");
        assert_eq!(event.kind, Some(EventKind::Stopped));
        assert!(event.cwd.is_some());
    }

    #[test]
    fn sessions_start_for_a_reason() {
        let mut input = fixture("SessionStart");
        for (source, expected) in [
            (None, StartSource::Startup),
            (Some("startup"), StartSource::Startup),
            (Some("resume"), StartSource::Resume),
            (Some("clear"), StartSource::Clear),
            (Some("compact"), StartSource::Compact),
            (Some("fork"), StartSource::Other),
        ] {
            input.source = source.map(Into::into);
            assert_eq!(
                event_kind("SessionStart", &input),
                Some(EventKind::SessionStarted(expected))
            );
        }
    }

    #[test]
    fn tools_that_wait_on_others_say_so() {
        let mut input = fixture("PreToolUse");
        for (tool, detail) in [
            ("Workflow", "running workflow"),
            ("Agent", "waiting for subagents"),
            ("Task", "waiting for subagents"),
        ] {
            input.tool_name = Some(tool.into());
            assert_eq!(
                event_kind("PreToolUse", &input),
                Some(EventKind::Working(Some(detail.into())))
            );
        }
    }

    #[test]
    fn a_subagents_tools_never_start_a_turn() {
        // A background subagent's tool calls carry on after its turn ended.
        let tool = parsed("PreToolUse", &raw_fixture("PreToolUse-subagent"));
        assert_eq!(tool.kind, Some(EventKind::Subagent));
        assert!(status_for(&tool, 1000).is_none());
        // The session's own still mark it running.
        let mut input = fixture("PreToolUse-subagent");
        input.agent_id = None;
        assert_eq!(
            event_kind("PreToolUse", &input),
            Some(EventKind::Working(Some("Read".into())))
        );
    }

    #[test]
    fn only_a_question_or_a_plan_is_a_dialog() {
        let status = |event: &str, detail: Option<&str>| SessionStatus {
            session_id: "s".into(),
            state: State::Running,
            detail: detail.map(Into::into),
            event: event.into(),
            at: 1,
            busy_since: None,
        };
        assert!(ClaudeCode.in_dialog(&status("PreToolUse", Some("AskUserQuestion"))));
        assert!(ClaudeCode.in_dialog(&status("PreToolUse", Some("ExitPlanMode"))));
        assert!(!ClaudeCode.in_dialog(&status("PreToolUse", Some("Bash"))));
        assert!(!ClaudeCode.in_dialog(&status("PreToolUse", None)));
        // A prompt that happens to read as one is no dialog.
        assert!(!ClaudeCode.in_dialog(&status("UserPromptSubmit", Some("AskUserQuestion"))));
    }

    #[test]
    fn an_idle_prompt_notification_is_idleness() {
        let mut input = fixture("Notification-idle");
        assert_eq!(event_kind("Notification", &input), Some(EventKind::Idle));
        input.notification_type = None;
        assert_eq!(event_kind("Notification", &input), Some(EventKind::Idle));
    }

    #[test]
    fn only_notifications_that_ask_the_user_need_input() {
        let mut input = fixture("Notification");
        for kind in [None, Some("permission_prompt"), Some("elicitation_dialog")] {
            input.notification_type = kind.map(Into::into);
            assert!(
                matches!(
                    event_kind("Notification", &input),
                    Some(EventKind::NeedsInput(_))
                ),
                "{kind:?}"
            );
        }
        let auth = parsed("Notification", &raw_fixture("Notification-auth"));
        assert_eq!(auth.kind, None);
        assert!(status_for(&auth, 1000).is_none());
    }

    #[test]
    fn unknown_events_and_anonymous_sessions_say_nothing() {
        assert!(parsed("PostToolUse", &raw_fixture("PreToolUse"))
            .kind
            .is_none());
        assert!(status_for(&parsed("Stop", "{}"), 1).is_none());
        assert!(ClaudeCode.parse_hook("Stop", "not json").is_err());
    }

    #[test]
    fn settings_install_every_hook_and_the_plete_permissions() {
        let hooks = HookSetup {
            exe: "/opt/it's here/plete".into(),
            task_id: "t-1".into(),
            allow: vec!["plete worktree".into(), "plete ls".into()],
            wake: true,
            ..Default::default()
        };
        assert!(ClaudeCode.wake_hook());
        let args = ClaudeCode.hook_args(&hooks).unwrap();
        assert_eq!(args[0], "--settings");
        let value: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        for event in HOOK_EVENTS {
            let groups = value["hooks"][event].as_array().unwrap();
            assert_eq!(groups.len(), 1, "{event}");
            let hook = &groups[0]["hooks"][0];
            assert_eq!(hook["type"], "command");
            assert_eq!(
                hook["command"],
                format!(r"'/opt/it'\''s here/plete' task-hook --task t-1 {event}")
            );
            assert_eq!(hook["timeout"], HOOK_TIMEOUT_SECS, "{event}");
            assert!(hook.get("async").is_none(), "{event}");
            let n = groups[0]["hooks"].as_array().unwrap().len();
            assert_eq!(n, if event == "SessionStart" { 2 } else { 1 }, "{event}");
        }
        // The wake channel, in the background beside the session's own hook.
        let watch = &value["hooks"]["SessionStart"][0]["hooks"][1];
        assert_eq!(watch["type"], "command");
        assert_eq!(
            watch["command"],
            r"'/opt/it'\''s here/plete' inbox watch --task t-1"
        );
        assert_eq!(watch["async"], true);
        assert_eq!(watch["timeout"], WAKE_TIMEOUT_SECS);
        assert_eq!(value["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert!(value["hooks"]["Stop"][0].get("matcher").is_none());
        assert_eq!(
            value["permissions"]["allow"],
            serde_json::json!([
                "Bash(plete worktree:*)",
                "Bash(jeet worktree:*)",
                "Bash(plete ls:*)",
                "Bash(jeet ls:*)"
            ])
        );
        assert!(value["permissions"].get("deny").is_none());
        // Inside Claude's sandbox plete could not see the agent's process.
        assert_eq!(
            value["sandbox"]["excludedCommands"],
            serde_json::json!(["plete", "jeet"])
        );
    }

    #[test]
    fn settings_start_no_wake_channel_unless_asked() {
        let hooks = HookSetup {
            exe: "/bin/plete".into(),
            task_id: "t".into(),
            ..Default::default()
        };
        let args = ClaudeCode.hook_args(&hooks).unwrap();
        let value: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        let start = value["hooks"]["SessionStart"][0]["hooks"]
            .as_array()
            .unwrap();
        assert_eq!(start.len(), 1);
        assert_eq!(
            start[0]["command"],
            "'/bin/plete' task-hook --task t SessionStart"
        );
        assert!(!args[1].contains("inbox watch"));
    }

    #[test]
    fn settings_carry_deny_rules() {
        let hooks = HookSetup {
            exe: "/bin/plete".into(),
            task_id: "t".into(),
            allow: vec!["plete ls".into()],
            deny: vec![
                "gh pr merge".into(),
                "git push --force".into(),
                "git push * main".into(),
            ],
            ..Default::default()
        };
        assert_eq!(ClaudeCode.enforcement(), Enforcement::Rules);
        let args = ClaudeCode.hook_args(&hooks).unwrap();
        let value: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(
            value["permissions"]["deny"],
            serde_json::json!([
                "Bash(gh pr merge *)",
                // A word: `--force-with-lease` is not caught.
                "Bash(git push --force *)",
                // Claude's trailing ` *` matches nothing only when it is the
                // rule's one `*`: `git push origin main` needs the first.
                "Bash(git push * main)",
                "Bash(git push * main *)",
            ])
        );
        assert_eq!(
            value["permissions"]["allow"],
            serde_json::json!(["Bash(plete ls:*)", "Bash(jeet ls:*)"])
        );
    }

    #[test]
    fn settings_add_config_rules_after_pletes_and_the_classifier_context() {
        let hooks = HookSetup {
            exe: "/bin/plete".into(),
            task_id: "t".into(),
            allow: vec!["plete ls".into()],
            deny: vec!["gh pr merge".into()],
            extra_allow: vec!["Read(~/notes/**)".into()],
            extra_deny: vec!["Bash(rm -rf:*)".into()],
            ..Default::default()
        };
        let args = ClaudeCode.hook_args(&hooks).unwrap();
        let value: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(
            value["permissions"]["allow"],
            serde_json::json!(["Bash(plete ls:*)", "Bash(jeet ls:*)", "Read(~/notes/**)"])
        );
        assert_eq!(
            value["permissions"]["deny"],
            serde_json::json!(["Bash(gh pr merge *)", "Bash(rm -rf:*)"])
        );
        assert!(value.get("autoMode").is_none());
        // Extra denies alone still make a deny list.
        let hooks = HookSetup {
            extra_deny: vec!["Bash(rm -rf:*)".into()],
            environment: Some("routine work".into()),
            ..hooks
        };
        let hooks = HookSetup {
            deny: Vec::new(),
            ..hooks
        };
        let args = ClaudeCode.hook_args(&hooks).unwrap();
        let value: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(
            value["permissions"]["deny"],
            serde_json::json!(["Bash(rm -rf:*)"])
        );
        assert_eq!(
            value["autoMode"]["environment"],
            serde_json::json!(["$defaults", "routine work"])
        );
    }

    #[test]
    fn it_interrupts_with_one_escape() {
        assert_eq!(ClaudeCode.interrupt_keys(), Some(&["Escape"][..]));
    }

    #[test]
    fn hook_output_blocks_a_stop_and_adds_context() {
        let value: serde_json::Value =
            serde_json::from_str(&ClaudeCode.continue_output("go on").unwrap()).unwrap();
        assert_eq!(value["decision"], "block");
        assert_eq!(value["reason"], "go on");
        let value: serde_json::Value =
            serde_json::from_str(&ClaudeCode.session_context_output("hello\nworld").unwrap())
                .unwrap();
        assert_eq!(value["hookSpecificOutput"]["hookEventName"], "SessionStart");
        assert_eq!(
            value["hookSpecificOutput"]["additionalContext"],
            "hello\nworld"
        );
    }

    fn transcript_path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/transcripts/claude-code")
            .join(format!("{name}.jsonl"))
    }

    #[test]
    fn recent_turns_pair_a_tool_call_with_its_result() {
        let turns = recent_turns(&transcript_path("tools"), 10).unwrap();
        // The subagent's and the meta record are left out.
        let said: Vec<(&str, &str)> = turns.iter().map(|t| (t.role, t.text.as_str())).collect();
        assert_eq!(
            said,
            [
                ("user", "Run the tests and fix what fails."),
                ("assistant", "Running them."),
                ("assistant", ""),
                ("assistant", "Fixed."),
            ]
        );
        let bash = &turns[1].tool_calls[0];
        assert_eq!(bash.name, "Bash");
        assert_eq!(bash.input_summary, r#"{"command":"cargo test"}"#);
        assert_eq!(
            bash.output_summary.as_deref(),
            Some("test a ... FAILED\nfailures: a")
        );
        // A result in blocks is read too.
        assert_eq!(
            turns[2].tool_calls[0].output_summary.as_deref(),
            Some("fn a() {}")
        );
        assert!(turns[3].tool_calls.is_empty());
        // Only the last n.
        let last = recent_turns(&transcript_path("tools"), 2).unwrap();
        assert_eq!(last.len(), 2);
        assert_eq!(last[1].text, "Fixed.");
    }

    #[test]
    fn recent_turns_make_one_turn_of_a_reply_and_leave_out_what_the_user_did_not_say() {
        let turns = recent_turns(&transcript_path("noisy"), 10).unwrap();
        let said: Vec<(&str, &str)> = turns.iter().map(|t| (t.role, t.text.as_str())).collect();
        // One reply in three records is one turn; a line that is not UTF-8 is
        // skipped; an interrupt notice, a reminder and a compact summary are
        // not the user's.
        assert_eq!(
            said,
            [
                ("user", "go"),
                ("assistant", "Part one.\n\nPart two."),
                ("user", "next prompt"),
                ("assistant", "Done."),
            ]
        );
        let call = &turns[1].tool_calls[0];
        assert_eq!(call.output_summary.as_deref(), Some("boom"));
        assert!(call.is_error);
        let ok = recent_turns(&transcript_path("tools"), 10).unwrap();
        assert!(!ok[1].tool_calls[0].is_error);
    }

    #[test]
    fn recent_turns_keep_ten_and_cut_a_tools_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut lines = Vec::new();
        for i in 0..12 {
            lines.push(format!(
                r#"{{"type":"user","message":{{"role":"user","content":"prompt {i}"}}}}"#
            ));
        }
        lines.push(
            r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t","name":"Bash","input":{}}]}}"#
                .into(),
        );
        lines.push(format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t","content":"{}"}}]}}}}"#,
            "x".repeat(900)
        ));
        std::fs::write(&path, lines.join("\n")).unwrap();
        let turns = recent_turns(&path, 10).unwrap();
        assert_eq!(turns.len(), 10);
        // 12 prompts and a reply, the last ten: prompts 3..=11 and the reply.
        assert_eq!(turns[0].text, "prompt 3");
        let output = turns[9].tool_calls[0].output_summary.as_ref().unwrap();
        assert_eq!(output.chars().count(), 501, "500 and the mark");
        assert!(output.ends_with('…'));
    }

    #[test]
    fn the_default_classifier_args_are_tool_less_and_isolated() {
        let args = ClaudeCode.classifier_args("haiku").unwrap();
        let pair = |flag: &str, value: &str| args.windows(2).any(|w| w[0] == flag && w[1] == value);
        assert_eq!(args[0], "-p");
        assert!(pair("--model", "haiku"));
        // The empty strings are real arguments.
        assert!(pair("--tools", ""));
        assert!(pair("--setting-sources", ""));
        for flag in [
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--no-chrome",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}: {args:?}");
        }
        for flag in [
            "--mcp-config",
            "--add-dir",
            "--allowedTools",
            "--dangerously-skip-permissions",
            "--settings",
            "--session-id",
        ] {
            assert!(!args.iter().any(|a| a == flag), "{flag}: {args:?}");
        }
        assert!(super::super::Generic.classifier_args("haiku").is_none());
    }

    fn pane(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/panes/claude-code")
            .join(format!("{name}.txt"));
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_draft_in_the_input_box_is_seen_but_not_the_placeholder() {
        assert!(ClaudeCode.has_draft(&pane("input-draft")));
        assert!(ClaudeCode.has_draft(&pane("input-draft-lines")));
        // Named, as plete starts it: the name is in the rule above the box,
        // and a message sent before shows above it.
        assert!(ClaudeCode.has_draft(&pane("input-draft-named")));
        // Dimmed: Claude's suggestion, not typed.
        assert!(!ClaudeCode.has_draft(&pane("input-placeholder")));
        assert!(!ClaudeCode.has_draft(&pane("input-suggestion")));
        // Empty after a turn; the message sent shows above it.
        assert!(!ClaudeCode.has_draft(&pane("input-empty")));
        // At the trust prompt there is no input box.
        assert!(!ClaudeCode.has_draft(&pane("trust-no-selected")));
        assert_eq!(undimmed("\x1b[39m❯ \x1b[2mTry this\x1b[0m!"), "❯ !");
        assert_eq!(undimmed("\x1b[1;2mdim\x1b[22mbold"), "bold");
    }

    #[test]
    fn the_trust_prompt_is_seen_and_accepted_one_step_at_a_time() {
        let no = pane("trust-no-selected");
        assert_eq!(ClaudeCode.startup_prompt(&no), Some(StartupPrompt::Trust));
        // Never Enter on "No, exit": that quits.
        assert_eq!(
            ClaudeCode.accept_trust(&no),
            Some(TrustStep::Select(vec!["Down"]))
        );
        let yes = pane("trust-yes-selected");
        assert_eq!(ClaudeCode.startup_prompt(&yes), Some(StartupPrompt::Trust));
        assert_eq!(
            ClaudeCode.accept_trust(&yes),
            Some(TrustStep::Confirm(vec!["Enter"]))
        );
    }

    #[test]
    fn no_prompt_means_no_keys() {
        let ready = pane("no-prompt");
        assert!(ClaudeCode.startup_prompt(&ready).is_none());
        assert!(ClaudeCode.accept_trust(&ready).is_none());
        assert!(ClaudeCode.accept_trust("").is_none());
    }

    #[test]
    fn a_wrapped_prompt_is_still_seen_but_an_unknown_selection_is_left_alone() {
        let narrow = pane("trust-no-selected").replace("created or one", "created or\n one");
        assert_eq!(
            ClaudeCode.startup_prompt(&narrow),
            Some(StartupPrompt::Trust)
        );
        let odd = pane("trust-no-selected").replace("❯ No, exit", "❯ Maybe");
        assert!(ClaudeCode.accept_trust(&odd).is_none());
    }

    #[test]
    fn the_selection_is_read_past_spacing_and_numbers_but_not_two_cursors() {
        let numbered = pane("trust-yes-selected")
            .replace("❯ Yes, I", "❯  2.  Yes,  I")
            .replace("  No, exit", "  1. No, exit");
        assert_eq!(
            ClaudeCode.accept_trust(&numbered),
            Some(TrustStep::Confirm(vec!["Enter"]))
        );
        let padded = pane("trust-no-selected").replace("❯ No, exit", "  ❯No, exit   ");
        assert_eq!(
            ClaudeCode.accept_trust(&padded),
            Some(TrustStep::Select(vec!["Down"]))
        );
        // Mid-redraw: no cursor, or both, is no step at all.
        let none = pane("trust-no-selected").replace("❯ No, exit", "  No, exit");
        assert!(ClaudeCode.accept_trust(&none).is_none());
        let both = pane("trust-no-selected").replace("  Yes, I", "❯ Yes, I");
        assert!(ClaudeCode.accept_trust(&both).is_none());
    }

    #[test]
    fn slug_matches_claude_layout() {
        assert_eq!(
            project_slug(Path::new("/home/user/plete")),
            "-home-user-plete"
        );
        assert_eq!(
            project_slug(Path::new("/home/me/.plete/worktrees/feat-x")),
            "-home-me--plete-worktrees-feat-x"
        );
    }

    #[test]
    fn sessions_get_an_id_a_name_and_a_prompt() {
        assert_eq!(
            ClaudeCode.new_session_args("abc", "Fix the login").unwrap(),
            ["--session-id", "abc", "-n", "Fix the login"]
        );
        assert_eq!(ClaudeCode.resume_args("abc").unwrap(), ["--resume", "abc"]);
        assert_eq!(
            ClaudeCode.prompt_args("--help me").unwrap(),
            ["--", "--help me"]
        );
    }

    fn transcript(name: &str, n: usize) -> LastTurn {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/transcripts/claude-code")
            .join(format!("{name}.jsonl"));
        last_turn(&path, n).unwrap()
    }

    fn at(time: &str) -> Option<i64> {
        crate::github::parse_timestamp(&format!("2026-10-10T22:{time}Z"))
    }

    fn texts(turn: &LastTurn) -> Vec<&str> {
        turn.messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn a_finished_turn_ends_on_its_whole_last_reply() {
        let turn = transcript("finished", 1);
        assert_eq!(turn.end, TurnEnd::Finished);
        assert_eq!(turn.at, at("01:02"));
        // The reply's text blocks are one message; a command typed at the
        // prompt afterwards starts no turn.
        assert_eq!(
            texts(&turn),
            ["The cookie had no `Max-Age`, so it died with the tab.\n\n\
              I set it to 30 days and pushed fix/login-cookie; tests pass."]
        );
        assert_eq!(turn.messages[0].at, at("01:00"));
    }

    #[test]
    fn the_last_n_replies_come_oldest_first_without_subagents() {
        let turn = transcript("finished", 5);
        assert_eq!(turn.messages.len(), 2);
        assert_eq!(texts(&turn)[0], "Looking at how the cookie is set.");
        assert!(!texts(&turn).iter().any(|t| t.contains("Subagent")));
    }

    #[test]
    fn an_api_error_is_the_ending_not_the_last_message() {
        let turn = transcript("api-error", 1);
        assert_eq!(
            turn.end,
            TurnEnd::ApiError(
                "Connection lost mid-response. The response above may be incomplete.".into()
            )
        );
        assert_eq!(turn.at, at("02:35"));
        assert_eq!(
            texts(&turn),
            ["Pushed fix/login-cookie; opening the PR next."]
        );
    }

    #[test]
    fn an_interrupted_turn_says_so_with_what_it_had_said() {
        let turn = transcript("interrupted", 1);
        assert_eq!(turn.end, TurnEnd::Interrupted);
        assert_eq!(turn.at, at("03:01"));
        assert_eq!(texts(&turn), ["Typing \"cl"]);
    }

    #[test]
    fn a_turn_mid_way_is_still_running() {
        let turn = transcript("mid-turn", 1);
        assert_eq!(turn.end, TurnEnd::Running);
        assert_eq!(turn.at, at("04:00"));
        assert_eq!(texts(&turn), ["Running the tests now."]);
    }

    #[test]
    fn a_missing_transcript_is_an_error() {
        assert!(last_turn(Path::new("/nonexistent/x.jsonl"), 1).is_err());
    }

    #[test]
    fn extracts_queued_prompt_summary() {
        let value: serde_json::Value =
            serde_json::from_str(r#"{"type":"queue-operation","content":"do a thing\nplease"}"#)
                .unwrap();
        assert_eq!(extract_summary(&value).unwrap(), "do a thing please");
    }

    #[test]
    fn extracts_user_message_summary() {
        let value: serde_json::Value =
            serde_json::from_str(r#"{"type":"user","message":{"content":[{"text":"hello"}]}}"#)
                .unwrap();
        assert_eq!(extract_summary(&value).unwrap(), "hello");
    }

    /// Run `f` with Claude's config directory a fresh temp one; the
    /// environment is the process's, so these tests take turns.
    fn with_config_dir<R>(f: impl FnOnce(&Path) -> R) -> R {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config = tempfile::tempdir().unwrap();
        let before = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", config.path());
        let out = f(config.path());
        match before {
            Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        out
    }

    #[test]
    fn a_fork_resumes_its_base_under_a_new_id() {
        assert_eq!(
            ClaudeCode.fork_args("base", "new", "my task").unwrap(),
            [
                "--resume",
                "base",
                "--fork-session",
                "--session-id",
                "new",
                "-n",
                "my task"
            ]
        );
    }

    #[test]
    fn headless_args_put_the_prompt_first_and_each_tool_list_in_one_value() {
        let allow = vec!["Read".to_string(), "Bash(git log:*)".to_string()];
        let opts = Headless {
            max_turns: 30,
            allow: &allow,
            deny: &[],
        };
        assert_eq!(
            ClaudeCode.headless_args("explore", &opts).unwrap(),
            [
                "-p",
                "explore",
                "--max-turns",
                "30",
                "--allowedTools",
                "Read,Bash(git log:*)"
            ]
        );
    }

    #[test]
    fn headless_args_deny_tools_and_leave_out_empty_lists() {
        let deny = vec!["Bash(git push:*)".to_string(), "Edit".to_string()];
        let opts = Headless {
            max_turns: 5,
            allow: &[],
            deny: &deny,
        };
        assert_eq!(
            ClaudeCode.headless_args("x", &opts).unwrap(),
            [
                "-p",
                "x",
                "--max-turns",
                "5",
                "--disallowedTools",
                "Bash(git push:*),Edit"
            ]
        );
        let none = Headless {
            max_turns: 1,
            ..Headless::default()
        };
        assert_eq!(
            ClaudeCode.headless_args("x", &none).unwrap(),
            ["-p", "x", "--max-turns", "1"]
        );
    }

    #[test]
    fn only_a_single_file_name_is_a_session_id() {
        with_config_dir(|_| {
            let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            for id in ["", ".", "..", "../x", "a/b", "/abs", "a\\b"] {
                assert!(
                    ClaudeCode.seed_session(from.path(), to.path(), id).is_err(),
                    "{id:?}"
                );
                assert!(
                    ClaudeCode.transcript_info(from.path(), id).is_none(),
                    "{id:?}"
                );
            }
            assert!(!session_dir(to.path()).unwrap().exists());
        });
    }

    #[test]
    fn a_failed_seed_leaves_no_partial_file_behind() {
        with_config_dir(|_| {
            let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            assert!(ClaudeCode
                .seed_session(from.path(), to.path(), "gone")
                .is_err());
            let dest = session_dir(to.path()).unwrap();
            assert_eq!(std::fs::read_dir(dest).unwrap().count(), 0);
            assert!(!ClaudeCode.has_session(to.path(), "gone"));
        });
    }

    /// A transcript in a fresh store for a directory, from `lines` written
    /// as given.
    fn transcript_of(dir: &Path, lines: &[Vec<u8>]) {
        let store = session_dir(dir).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("s.jsonl"), lines.join(&b'\n')).unwrap();
    }

    fn line(value: serde_json::Value) -> Vec<u8> {
        value.to_string().into_bytes()
    }

    #[test]
    fn a_reply_with_no_counted_usage_does_not_reset_the_last_input_size() {
        with_config_dir(|_| {
            let dir = tempfile::tempdir().unwrap();
            let reply = |usage: serde_json::Value| {
                line(serde_json::json!({"type":"assistant","message":{"usage":usage,"content":[]}}))
            };
            transcript_of(
                dir.path(),
                &[
                    reply(serde_json::json!({"input_tokens": 7, "cache_read_input_tokens": 90})),
                    reply(serde_json::json!({"output_tokens": 3})),
                    reply(serde_json::json!({})),
                    reply(serde_json::json!({"input_tokens": 0, "cache_read_input_tokens": 0})),
                    line(
                        serde_json::json!({"type":"assistant","message":{"model":"<synthetic>",
                        "usage":{"input_tokens": 5},"content":[]}}),
                    ),
                ],
            );
            let info = ClaudeCode.transcript_info(dir.path(), "s").unwrap();
            assert_eq!(info.last_input_tokens, 97);
        });
    }

    #[test]
    fn a_transcript_with_no_usage_has_no_info() {
        with_config_dir(|_| {
            let dir = tempfile::tempdir().unwrap();
            transcript_of(
                dir.path(),
                &[
                    line(serde_json::json!({"type":"user","message":{"content":"hi"}})),
                    line(serde_json::json!({"type":"assistant","message":{"content":[]}})),
                ],
            );
            assert!(ClaudeCode.transcript_info(dir.path(), "s").is_none());
        });
    }

    #[test]
    fn unreadable_lines_are_skipped_not_fatal() {
        with_config_dir(|_| {
            let dir = tempfile::tempdir().unwrap();
            transcript_of(
                dir.path(),
                &[
                    vec![0xff, 0xfe, b'{', 0x80],
                    b"not json".to_vec(),
                    line(serde_json::json!({"type":"assistant","message":{
                        "usage":{"input_tokens": 12},
                        "content":[{"type":"tool_use","name":"Read","input":{"file_path":"/x/y"}}]}})),
                ],
            );
            let info = ClaudeCode.transcript_info(dir.path(), "s").unwrap();
            assert_eq!(info.last_input_tokens, 12);
            assert_eq!(info.files_read, ["/x/y"]);
        });
    }

    #[test]
    fn a_session_is_seeded_into_another_directorys_store_once() {
        with_config_dir(|config| {
            let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let source = session_dir(from.path()).unwrap();
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("base.jsonl"), "one\n").unwrap();
            std::fs::write(source.join("other.jsonl"), "x\n").unwrap();

            ClaudeCode
                .seed_session(from.path(), to.path(), "base")
                .unwrap();
            let dest = session_dir(to.path()).unwrap();
            assert!(dest.starts_with(config));
            assert_eq!(
                std::fs::read_to_string(dest.join("base.jsonl")).unwrap(),
                "one\n"
            );
            assert!(!dest.join("other.jsonl").exists());
            assert_eq!(
                std::fs::read_to_string(source.join("base.jsonl")).unwrap(),
                "one\n"
            );
            assert!(ClaudeCode.has_session(to.path(), "base"));

            // Seeding again leaves what the fork has written alone.
            std::fs::write(dest.join("base.jsonl"), "changed\n").unwrap();
            ClaudeCode
                .seed_session(from.path(), to.path(), "base")
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(dest.join("base.jsonl")).unwrap(),
                "changed\n"
            );
            assert!(ClaudeCode
                .seed_session(from.path(), to.path(), "missing")
                .is_err());
        });
    }

    #[test]
    fn a_transcript_gives_its_last_input_size_and_the_files_it_read() {
        with_config_dir(|_| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let src = root.join("src/main.rs");
            let lines = [
                serde_json::json!({"type":"user","message":{"content":"go"}}),
                serde_json::json!({"type":"assistant","message":{"id":"m1",
                    "usage":{"input_tokens":10,"cache_read_input_tokens":100,"cache_creation_input_tokens":5,"output_tokens":9},
                    "content":[{"type":"tool_use","name":"Read","input":{"file_path":src}},
                               {"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}),
                serde_json::json!({"type":"assistant","isSidechain":true,"message":{"id":"s1",
                    "usage":{"input_tokens":9999},
                    "content":[{"type":"tool_use","name":"Read","input":{"file_path":root.join("side.rs")}}]}}),
                serde_json::json!({"type":"assistant","message":{"id":"m2",
                    "usage":{"input_tokens":1,"cache_read_input_tokens":200,"cache_creation_input_tokens":4},
                    "content":[{"type":"tool_use","name":"Read","input":{"file_path":src}},
                               {"type":"tool_use","name":"Read","input":{"file_path":"/etc/hosts"}},
                               {"type":"text","text":"done"}]}}),
            ];
            let store = session_dir(dir.path()).unwrap();
            std::fs::create_dir_all(&store).unwrap();
            let body: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            std::fs::write(store.join("s.jsonl"), body.join("\n")).unwrap();

            let info = ClaudeCode.transcript_info(dir.path(), "s").unwrap();
            assert_eq!(info.last_input_tokens, 205);
            assert_eq!(info.files_read, ["src/main.rs", "/etc/hosts"]);
            assert!(ClaudeCode.transcript_info(dir.path(), "none").is_none());
        });
    }

    /// The check behind the fork launch (design step 1), by hand against the
    /// mock API: `cargo test -- --ignored a_fork_started_in_another_cwd`
    /// with `CLAUDE_BIN` the `claude` to try. A base seeded into another
    /// directory's store must resume there as a fork under the new id,
    /// leaving the base's transcript as it was.
    #[test]
    #[ignore]
    fn a_fork_started_in_another_cwd_finds_its_seeded_base() {
        let bin = std::env::var("CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
        // A temp config directory, so the real one is never written to.
        with_config_dir(|_| {
            let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let (base, new) = (
                uuid::Uuid::new_v4().to_string(),
                uuid::Uuid::new_v4().to_string(),
            );
            let run = |dir: &Path, args: Vec<String>| {
                std::process::Command::new(&bin)
                    .current_dir(dir)
                    .args(["-p", "reply with ok"])
                    .args(args)
                    .output()
                    .unwrap()
            };
            let out = run(
                from.path(),
                ClaudeCode.new_session_args(&base, "base").unwrap(),
            );
            assert!(out.status.success(), "{out:?}");
            let base_file = format!("{base}.jsonl");
            let original = session_dir(from.path()).unwrap().join(&base_file);
            let before = std::fs::read(&original).unwrap();
            ClaudeCode
                .seed_session(from.path(), to.path(), &base)
                .unwrap();
            let out = run(
                to.path(),
                ClaudeCode.fork_args(&base, &new, "fork").unwrap(),
            );
            assert!(out.status.success(), "{out:?}");
            assert!(ClaudeCode.has_session(to.path(), &new));
            assert!(!ClaudeCode.has_session(from.path(), &new));
            // The fork wrote to neither copy of the base.
            assert_eq!(before, std::fs::read(&original).unwrap());
            let seeded = session_dir(to.path()).unwrap().join(&base_file);
            assert_eq!(before, std::fs::read(seeded).unwrap());
        });
    }
}
