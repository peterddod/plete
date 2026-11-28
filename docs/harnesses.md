# Adding a harness

A *harness* is everything plete knows about one coding agent. Claude Code's is
`src/harness/claude.rs`. Adding another (OpenCode, Goose, …) should take one
self-contained PR: a module, a line in the registry, fixtures and tests. No
other part of plete should need to change, because the rest of plete sees only
the `Harness` trait (`src/harness/mod.rs`) and its neutral events.

## What to implement

Create `src/harness/<name>.rs` with a unit struct that implements `Harness`,
and add it to `HARNESSES` in `src/harness/mod.rs`. Only the first three
methods are required. Every other method defaults to "not supported", and
plete does without that feature:

| Method | What it is for | When it is unsupported |
| --- | --- | --- |
| `id` | the name for `harness = "…"` in config.toml | (required) |
| `name` | the name shown in messages | (required) |
| `default_command` | the binary run when config.toml names no command | `None`: a command has to be configured |
| `runs_program` | recognises `agent = "/path/to/bin"` without a `harness` key | the user sets `harness` |
| `tested_version` | the latest version you tested; older ones get a warning | no version check |
| `new_session_args(id, name)` | starts a session under an id plete picks | no recorded sessions, no resume, no assistant |
| `resume_args(id)` | resumes a recorded session | as above |
| `can_fork` | whether `fork_args` and `seed_session` work; plete forks only when it is true | `false`: a task with a fork base starts a cold session |
| `fork_args(base, id, name)` | starts a new session `id` as a fork of recorded session `base` (Claude Code: `--resume <base> --fork-session --session-id <id> -n <name>`), for a task with a fork base on its first start; plete records `id` before launch, never `base`, and every later start resumes `id` | as `can_fork` |
| `seed_session(from, to, id)` | copies the one session `id` from where the agent keeps those started in `from` to where it looks for those started in `to` (which must exist), skipping one already there, so a fork started in `to` finds its base | nothing is copied (a harness with `fork_args` needs it) |
| `transcript_info(dir, id)` | the size of a session's last input in tokens and the files it read, from the agent's own record | the warm-up build cannot size or list what a base read |
| `headless_args(prompt, opts)` | runs one prompt to completion with nobody at the terminal, within `max_turns` and the tools allowed and denied (the warm-up build adds Claude Code's own read-only flags in `warmup/argv.rs`: `--permission-mode dontAsk`, `--setting-sources ""`, `--strict-mcp-config`, `--output-format json`, `--session-id`) | a profile with `[warmup]` cannot be built |
| `forget_session(dir, id)` | deletes the agent's record of session `id` started in `dir`, so a replaced warm-up base or a cleared one leaves nothing in the agent's store | the old base's transcript stays in the agent's store |
| `prompt_args(prompt)` | gives the interactive session its first prompt (after every other argument) | `task new --prompt` (the task is still made), and `task send` to an agent that is not running, fail with a clear message, also when the start would wait on a pause, stop or `max_live`, so nothing waits for a start that could not give it; a message held for a paused task whose agent runs waits for the resume to type it in, or, if the agent is gone by then, for the next delivery |
| `hook_args(&HookSetup)` | installs plete's hooks for this launch only, plus permission for the commands in `HookSetup::allow` (pre-approved without a prompt, not a limit; for a task: `plete worktree`, `plete ls`, `plete report`; for a manager, also the read-only plete commands and the commands of each capability it holds) and, when the harness enforces rules, refusal of the commands in `HookSetup::deny` (see [Deny rules](#deny-rules)) | no status, `task send` types straight in |
| `hook_file(&HookSetup, path)` | `hook_args` read from a file instead: what to write at `path` and the arguments naming it (Claude Code: `--settings <path>`). plete writes it 0600 under `$PLETE_HOME/run/<task id>/`, outside the task, at each launch, so the hooks and rules cost the command line, which shares tmux's 16KB limit with the first prompt, only the path; a launch removes the files of the task's sessions no longer running, and the rest go with the task at archive and delete. A harness may have this without `hook_args`; the file is always `<session>.json`, whatever format it holds | `hook_args` on the command line |
| `enforcement` | how far the harness enforces `HookSetup::deny`: `Enforcement::Rules` when its own permission rules refuse those commands (a `Sandbox` level waits for a confined placement, which is future work) | `None`: deny rules are dropped, a parented task launches with a warning that its agent is not stopped from force-pushing or merging, and `plete manager new` refuses the harness, naming "deny rules" |
| `interrupt_keys` | the tmux keys that end the running turn and keep the session (Claude Code: `Escape`); plete presses them once, only while the agent is running or waiting on a prompt a hook reported since its launch (never at a startup prompt), and only when `has_draft` sees no unsent text (and, while waiting or while `in_dialog` says it shows a dialog of its own, no one is attached to the session, who may be typing into the prompt). A harness with these keys needs `hook_args` or `hook_file` too, or no hook ever reports and nothing is pressed, and `has_draft`, or the keys are pressed over what the user is typing | `None`: `plete task interrupt` refuses, and `plete task pause` says it could not interrupt the task and leaves its turn to end, after which it is handed nothing until resumed (with no hooks, what waited is then typed in, as `task send` would) |
| `in_dialog` | whether a status that reads as working is the agent showing the user a dialog of its own (Claude Code: a PreToolUse for `AskUserQuestion` or `ExitPlanMode`, which, with no hook for the answer, stays the status until the next tool call or the end of the turn), for `interrupt_keys` to leave alone while someone is attached | `false`: only a waiting status counts as a prompt |
| `parse_hook(event, raw)` | turns a hook's stdin into a `HookEvent` | – |
| `wake_hook` | whether the harness can have a wake channel: `hook_args`/`hook_file` then add a background session-start hook running `plete inbox watch` when `HookSetup::wake` asks (see [The wake channel](#the-wake-channel)) | `false`: what is queued waits for `continue_output` at the turn's end, or is typed in once the agent is idle |
| `wake_env` | reads, and removes from the environment, how the session whose hook runs `plete inbox watch --harness <id>` takes messages from outside it (Claude Code: its messaging socket, token and process id), returning a `waiter::WakeEnv` with the harness's wire format | `None`: the watcher ends at once |
| `continue_output(reason)` | what a turn-end hook prints so the agent carries on with queued messages | queued messages are typed in once it is idle |
| `session_context_output(context)` | what a session-start hook prints to add context (the assistant's summary, a manager's summary, a task's brief) | the assistant starts without its summary; a manager reads its `BRIEF.md`, as its `AGENTS.md` says |
| `last_messages(dir, id, n)` | reads a session's last `n` messages and how its last turn ended (finished, interrupted, an API error, still running) from the agent's own record | `plete task last` says the agent's record cannot be read |
| `classifier_args(model)` | the arguments, after the agent's command, that make it a tool-less, settings-less one-shot call: prompt on stdin, answer on stdout, no MCP servers, no hooks, no session kept (Claude Code: `-p --model <m> --tools "" --strict-mcp-config --setting-sources "" --disable-slash-commands --no-session-persistence --no-chrome`; the empty strings are real arguments). Used by budget `auto` | `None`: `auto` needs `[budget] classifier_command` set, and fails (as `on`) without it |
| `recent_turns(dir, id, n)` | a session's last `n` turns for the classifier's bundle: user and agent text, each tool call with its input and its result cut to 500 characters (one reply's blocks are one turn; a failed call is marked) | the bundle says there is no transcript for this harness |
| `has_session`, `sessions`, `copy_sessions`, `latest_activity` | read the agent's own session store for a directory | sessions are only what plete recorded; `plete import` copies none |
| `startup_prompt(pane)`, `accept_trust(pane)` | spot a prompt that blocks the agent before its first hook, and accept a trust prompt one key at a time | the task shows `needs input – startup prompt?` after 15s |
| `instructions_file`, `instructions_import` | the file the agent reads its instructions from, and, when that is not `AGENTS.md`, what plete writes in it to import `AGENTS.md` (Claude Code: `CLAUDE.md` holding `@AGENTS.md`) | none of plete's instruction files is written for it |

A manager needs five of these: `new_session_args` and `resume_args`
(plete installs hooks, deny rules and the first prompt only on a recorded
session), `hook_args` or `hook_file`, `continue_output`, `interrupt_keys`
and `Enforcement::Rules`. Making one
on a harness without them all (`plete manager new`) is refused, naming each that is missing ("recorded sessions", "hook
events", "continue-turn output", "interrupt_keys", "deny rules"), and so
is starting one made before the configured harness changed; a worker
starts without them. A manager is started with a first prompt, so its
harness needs `prompt_args` too; without it the manager is made, and
`plete manager new` says its agent did not start. Only a worker with a parent is warned, and
only when the harness has no deny rules.

`AgentSpec::supports_sessions` and `AgentSpec::has_hooks` (`hook_args` or
`hook_file`) check whether these methods return `Some`, so they must return `Some` for any arguments, empty
ones included.

### Hooks

plete's hook command is `plete task-hook --task <id> <Event>`, with the event's
payload on stdin; `<id>` is `HookSetup::task_id`, the task plete launched the
agent for, and only a hook that names it, and runs as a descendant of the
process plete starts in the task's pane, reports to the task's parent (plete
identifies callers by process ancestry; the agent's own `plete` commands are
held to the same, so a harness that runs hooks or shell tools from a
separate daemon gets status but no reports, and gated commands refused). For
any harness except Claude Code, add `--harness <id>` so that `task-hook`
hands the payload to your `parse_hook`. A hook has to be quick,
must print nothing on stdout except the outputs above, and always exits 0.
`task-hook` takes care of that: `parse_hook` only reads the payload.

If the agent can take hooks only from a file, not a flag or an environment
variable, implement `hook_file` instead of `hook_args`. If it cannot start
a session under an id plete picks, plete has to learn the id from the first
hook instead of recording it before launch. That needs a change to the
trait, so raise it in the PR.

### Mapping hook payloads to events

`parse_hook` returns a `HookEvent`: the harness's own event `name` (kept in
the status file), the `session_id`, the session's `cwd` (used to find the
task), its `transcript` file when the payload names one (where the wake
channel looks for what it posted), and a `kind`. Map each event the agent sends to the `EventKind` that
describes it, and use `None` for events plete does not use:

| `EventKind` | Meaning | Status shown | Claude Code event |
| --- | --- | --- | --- |
| `SessionStarted(source)` | a session began; `source` is `Startup`, `Resume`, `Clear`, `Compact` or `Other` | `idle` | `SessionStart` |
| `Working(detail)` | busy; `detail` is the prompt's first line or the tool in use | `running – <detail>` | `UserPromptSubmit`, `PreToolUse` |
| `Subagent` | a subagent's work (a tool it uses, or its end), which can outlive the turn that started it | a `running` status is kept, brought up to date, and a `waiting` one becomes `running` again; any other is left as it is | `SubagentStop`, `PreToolUse` with an `agent_id` |
| `Idle` | sitting at its prompt without a turn having just ended | `idle`; the queue is typed in, unless a wake channel watches the session | `Notification` with `idle_prompt` |
| `NeedsInput(detail)` | stopped mid-turn for a permission or a question | `needs input – <detail>` | `Notification` with `permission_prompt` or `elicitation_dialog` (or no type); others are ignored |
| `Stopped` | a turn finished | `idle`; the queue is handed over | `Stop` |
| `Ended { cleared }` | the session is over; `cleared` when a new one replaces it in the same window, as `/clear` does | `ended` | `SessionEnd` (`cleared` when its `reason` is `clear`) |

Cut details with `status::first_line(text, status::DETAIL_MAX)`. Map
work that is not the session's own turn to `Subagent`, never `Working`: a
background subagent ending after the turn's `Stopped` would otherwise mark
an idle session running, where it stays, with every message to it queued
as busy, until its next turn. The cost, accepted: a turn Claude Code
starts itself when a background subagent finishes has no `UserPromptSubmit`,
so it shows `idle` until the session's own first `PreToolUse` (the whole turn,
if the reply is text only). Messages queued meanwhile are typed into that
turn rather than held for its `Stop`, and the turn is not charged to the
budget. It lasts one turn; the `Stop` corrects it. A
`Clear` or `Other` start records the new session as following on from the
task's previous one. A `Compact` start keeps whatever state the session was
in. Map to `NeedsInput` only what blocks until the user answers: an
informational notification mapped there tells a parent its task waits on
the user when it does not.

For a task with a parent (one the assistant made), some events also become
`status` reports to the parent: `NeedsInput` (once until the prompt is
answered), `Ended` unless `cleared` or the task was stopped (`plete manager
stop`), and `Idle` for longer than `[managers]
idle_report_mins`, which `plete watch` and the assistant's own Stop hook look
for. A task with a budget is charged from its own hooks (attributed, as
these reports are): a turn for each `Stopped`, and the time from the first
`Working` or `NeedsInput` of a busy spell to the `Stopped`, `Ended` or
`Idle` that closes it (the status file keeps when the spell began, and
`plete watch` charges a long one as it goes, while its agent's pane is
alive: an agent that died with no `Ended` is charged no more). A turn plete
ends with `interrupt_keys` (`plete task interrupt`, `plete task pause`) is
charged, while its agent's pane is alive, and its status set idle, by plete
itself; one the user interrupts
stays charged until the harness's `Idle` or next `Stopped`, so a harness
that maps no `Idle` charges it until its next turn ends. A harness
with no `Stopped` event is charged no turns. A task that is paused
or stopped, or that its turn's charge used its budget up, is handed nothing
at `Stopped` or `Idle`: no `continue_output` is printed and the queue stays
in its inbox. An `Ended` that is not `cleared` frees a slot under `[managers]
max_live`: when a start waits on it, the hook leaves a detached `plete manager
drain --after <task>` behind, which waits a few seconds for the task's pane
to go and then starts what waits. On a harness with no hooks, or one that
maps no `Ended`, nothing drains when its agent exits: a queued start waits
for the next `plete watch` poll, TUI refresh, `plete task stop` or
`resume`, or a `plete manager drain`. The same task's `SessionStarted` prints its brief through
`session_context_output` (a manager's: its summary, brief included, and
what is queued for it, handed over unless it is held); a harness that
returns `None` there gets none.
Both need the hook to carry `--task <id>` (`hook_args` or `hook_file`) and to run as a
descendant of the process plete starts in the task's pane: plete reports and
briefs only when `--task` names the task found and plete confirms, by walking
the hook's process ancestry up to that recorded process, that it is that
task's agent. The environment is only a hint. Status needs only `--task` or
the cwd, so a hook run by a plugin host, daemon or server outside the
pane's process tree still shows status, and idle reports (swept from
status) still go out, but it silently never sends the other reports or
briefs; run hooks as children of the agent. The same holds for the agent's
shell tool: its `plete report`, `plete worktree add` and other gated plete
commands are refused ("plete can't confirm this is task X's agent") unless
they run under the pane's process. So a harness that runs shell tools in a
sandbox with its own process ids, as Claude Code's sandbox does on Linux
(bubblewrap with a pid namespace), must run `plete` outside it. plete also
writes under `$PLETE_HOME` (its index, the repository store, task
directories), which a sandbox confining writes to the working directory
refuses on any platform. So Claude Code's settings from plete list `plete` in
`sandbox.excludedCommands`, for every launch. The cost, when the user turns
the sandbox on: plete runs unconfined, and Claude Code decides per Bash
command, so a command that chains other commands with `plete` may run them
unconfined too. Only what the harness knows (the `clear` reason, say) belongs in its module:
the reporting itself is plete's.

### The wake channel

Optional. A harness whose agent can take a message from outside its
session while it runs (Claude Code's messaging socket) can have plete hand
it what is queued for it as soon as it is queued, rather than at its turn's
end or by typing. `wake_hook` returns `true`, and when `HookSetup::wake` is
set (from `wake_hook` and `[harness] wake`, on by default), the hooks install
a second session-start hook that runs `plete inbox watch --task <id>` in the
background for the session's life (Claude Code: `"async": true` with a
`timeout` of `WAKE_TIMEOUT_SECS`). The watcher must run as a descendant of
the agent's process, prints nothing and always exits 0. It needs, all from
the harness's module:

- `wake_env`: the session's socket, token and agent process id, read from
  the hook's environment and removed from it, so nothing the watcher
  starts inherits the token, and the wire format (Claude Code:
  `claude::wake_lines`, an `auth` line with the token, then a `user`
  message). The token must never reach a file, argv or log line;
- `parse_hook` filling `HookEvent.transcript` at session start: the watcher
  confirms each batch by finding its nonce in the transcript, and takes a
  batch not found as refused, falling back to the queue for good for that
  session;
- the events that set the session's status (`Stopped` or `Idle`,
  `NeedsInput`, `Ended`): the watcher reads the status file, posts nothing
  while the agent waits on a prompt (a post would wait behind it), and
  ends with the session.

For any harness except Claude Code, add `--harness <id>` to the command, as
for `task-hook`. The user's own `plete task send` to an idle agent is still
typed in; everything else goes through the channel and arrives as the
harness frames a message from outside the session (Claude Code: from
another session, which cannot approve anything). See
[agent-hierarchy.md §12](design/agent-hierarchy.md#12-message-delivery-through-a-watcher-phase-2a).

## Deny rules

`HookSetup::deny` lists commands the agent must not run. By default plete
fills it only for a task with a parent, and for a review's agent, with the
commands of each capability whoever asked does not hold (the last item
below). The rest of the list below is opt-in: with `[permissions] guards =
true` it goes to the assistant, every task and every review's agent, so a
user's own `git push --force-with-lease` keeps working only without it. With
`[review] read_only = true` a review's agent is also denied every push, and
commenting on or reviewing the pull request through the API. `[permissions.<role>]
deny` adds rules of your own.
The legacy, deprecated `[review] command` of a review the assistant asked
for is the exception (the review agent that replaces it is launched like
any other, deny rules and all): it is the user's own command, run by `plete
review-job` rather than launched through a harness, so it gets no deny rules,
and `plete review` warns when it starts one.
The list under `guards` is:

- force pushes (`--force*`, `-f`, a `+` refspec, `--mirror`), `--all`
  and its git 2.46 synonym `--branches`, and pushes naming a default
  branch: `main`, `master` and the default branches of the repos plete has
  indexed, up to eight in all, the ones most repos use first, as a
  destination (`git push *
  main`, `*:main`, and `*heads/main`, which covers `refs/heads/main` and
  `heads/main` with or without a source);
- merging outside `plete pr merge`: `gh pr merge`, the REST merge endpoints
  (`pulls/*/merge`, and `repos/*/merges`, which merges branches) through
  `gh api` or `curl`, matched where the path ends there (followed by a
  space or nothing, so `repos/acme/mergesort/pulls` or
  `contents/docs/merges.md` still run), and the GraphQL `mergePullRequest`,
  `enablePullRequestAutoMerge`, `mergeBranch` and `enqueuePullRequest`
  mutations (any `gh api` or `curl` command naming one, flags before
  `graphql` included);
- for a parented task (and a review, by whoever asked for it) only, with or
  without `guards`, the commands of each capability it does not
  hold: `gh pr comment` and `gh issue comment` without `pr.comment`,
  `gh pr review` without `pr.review`. A held capability's commands are
  not denied, but still go to the user's permission prompt (a worker's
  allow list stays `plete worktree`, `plete ls` and `plete report`; a
  manager, started with nobody at its pane, has the commands of what it
  holds pre-approved, read at each start). The assistant is never denied these: it holds them by
  default, and at worst the user approves them at the prompt. Only these
  commands are denied, not the same through `gh api` or `curl` (see
  below).

A repo's default branch is what plete recorded when it cloned or imported
it: `origin/HEAD`, or, without one, the branch checked out then, which may
be a feature branch. That name is then denied as a push destination in
every repo, to every agent under `guards`; a push the agent
cannot make, say so, and push it yourself.

`plete pr merge` runs `gh` from plete's own process, so the merge denies do
not touch it.

**Pattern syntax.** Each entry is neutral, not any harness's own rule
syntax: words matched from the start of the command, where `*` matches any
run of characters, and the command may carry further arguments after the
pattern. A harness renders each entry in its own syntax. Claude Code's is
`Bash(<pattern> *)`, or `Bash(<pattern>)` when the pattern already ends in
`*`. Claude Code lets a trailing ` *` match the bare command too, but only
when it is the rule's one `*`, so a pattern with a `*` of its own also gets
`Bash(<pattern>)`, for the bare command. So `gh pr merge` becomes
`Bash(gh pr merge *)`, `git push --force*` stays `Bash(git push --force*)`,
and `git push * main` becomes `Bash(git push * main)` and
`Bash(git push * main *)`: with only the second, `git push origin main`
would get through. Allow rules keep the `Bash(<prefix>:*)` form.
Claude Code checks deny rules from `--settings` before any allow rule from
any scope, and a denied command cannot be approved at the prompt. plete
leaves the `deny` key out when the list is empty.

Patterns are anchored at the start of the command on purpose: an
unanchored `*gh pr merge*` would also refuse `git commit -m "… gh pr merge
…"` or `rg 'gh pr merge'`, with no way for the user to approve them.

**What deny rules do not do.** They are a lint against honest mistakes, not
a gate. They do not catch:

- global options before the subcommand: `git -C . push -f`,
  `git -c a=b push --force`, `gh pr --repo o/r merge 3`;
- a command inside another: `sh -c 'git push --force'`, `xargs`, `env`;
- combined short flags (`git push -uf`), abbreviated long options
  (`git push x --mirr`), and git or shell aliases;
- a push whose destination is implied rather than named: a bare
  `git push` whose upstream is a default branch, and `git push origin HEAD`
  or `@` (or a bare push with `push.default=current`) while on one;
- a quoted refspec (`"HEAD:main"`), and a wildcard one
  (`'refs/heads/*:refs/heads/*'`);
- a GraphQL merge mutation read from a file
  (`gh api graphql -F query=@merge.graphql`, `--input body.json`):
  denying those would refuse read queries kept in files too;
- a REST merge endpoint quoted or carrying a query string
  (`curl -X PUT "https://api.github.com/repos/o/r/pulls/3/merge"`,
  `gh api 'repos/o/r/merges'`): matching what follows `merge` would refuse
  `repos/acme/mergesort/pulls` too, and quoted variants are not listed;
- the default branches of indexed repos past the eight listed;
- moving a branch through the REST refs endpoint
  (`gh api -X PATCH repos/o/r/git/refs/heads/main`): denying it would also
  refuse reading the ref;
- committing through the API: the REST contents endpoint
  (`gh api -X PUT repos/o/r/contents/README.md`, which commits to the
  default branch when no `branch` is given) and the GraphQL
  `createCommitOnBranch` mutation: denying them would refuse reading files,
  or committing to the task's own branch;
- commenting and reviewing through the API, for a parented task without
  `pr.comment` or `pr.review`: `gh api repos/o/r/issues/3/comments -f
  body=…`, `gh api -X POST repos/o/r/pulls/3/reviews -f event=APPROVE`, and
  the GraphQL `addComment` and `addPullRequestReview` mutations: denying
  them would refuse reading comments and reviews too, so these still reach
  the user's prompt;
- scripts the agent writes and runs, MCP tools, and `!` commands typed in
  the session (only the agent's Bash tool is checked);
- anything outside the agent's own tools: a deny on `Edit` covers Claude
  Code's file tools, not a shell that writes the same file.

The rules are a snapshot taken at launch: a repo indexed later, or a
capability granted later, takes effect the next time the agent starts. The
real control on a default branch is GitHub branch protection or a ruleset;
set one. Agents run locally and unconfined: a hard boundary (writes
confined to the task's directory, no `tmux` or `sqlite3`) would need a
confined placement, which is future work
([agent-hierarchy.md §11](design/agent-hierarchy.md#11-placement)).

`permissions.rs` has a table of commands that must and must not be denied,
checked against a model of Claude Code's matching (`claude_match`), and a
`KNOWN_GAPS` list pinning the bypasses above. The model is not Claude Code
itself, so check these by hand when you raise `tested_version` (last done
for Claude Code 2.1.296):

- a rule ending in ` *` matches the bare command (`gh pr merge`);
- a rule with another `*` before its trailing ` *` does not match the bare
  command (`Bash(git push * main *)` lets `git push origin main` through),
  and the extra `Bash(git push * main)` denies it, while
  `git push origin main-fix` still runs;
- a `*` in the middle of a rule matches (`gh api repos/o/r/pulls/3/merge`);
- `gh pr merge` is refused outright, with no prompt to approve it;
- Esc while the agent is running ends the turn, and the transcript records
  `[Request interrupted by user`;
- Esc at a permission prompt refuses the tool call and ends the turn.

## Fixtures and tests

- **Hook payloads**: put one real payload per event in
  `tests/fixtures/hooks/<id>/<Event>.json`, captured from the agent (log
  stdin from a hook) and trimmed of anything private. In your module, test
  that every installed event maps to the right `EventKind`, and through
  `status::status_for` to the right state and detail (see
  `each_event_leaves_the_session_in_its_state` in `claude.rs`). Also test that
  unknown events and payloads with no session id say nothing.
- **Panes**: if the agent has a startup prompt, capture it with
  `tmux capture-pane -p` in each state (nothing selected yet, accept selected,
  no prompt) into `tests/fixtures/panes/<id>/`. Test that `accept_trust` never
  returns a confirming key unless the accept option is the one selected.
- **Launch arguments**: test each `*_args` method, and that the hook arguments
  install every event with the plete binary path shell-quoted (and, with
  `wake_hook`, the watcher only when `HookSetup::wake` is set), render
  `HookSetup::deny` in the harness's syntax, and leave deny rules out when
  the list is empty. Check by hand that the keys `interrupt_keys` returns
  end a turn in the real agent.
- **Integration**: `tests/integration.rs` runs plete against a stub `tmux`
  that records each call (`stub_tmux`, `calls_of`) and feeds hooks through
  `task-hook` (`StoreLab::hook`). Add a test that `plete task open` with
  `PLETE_AGENT=<your binary>` launches the arguments you expect.

Then run `cargo fmt --check`, `cargo clippy --all-targets` and `cargo test`.
Record the version you tested in `tested_version`, and add the harness to the
README's harness section.
