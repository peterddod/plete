<p align="center">
  <img src="assets/banner.png" alt="plete — global git repository index and worktree manager" width="800">
</p>

# plete

Global git repository index and worktree manager.

`plete` keeps a canonical store of repository trunks, organises work into **tasks** — a directory per piece of work, with as many git worktrees inside it as the work needs — and maintains a SQLite index so you can list, find, and jump into repos quickly. The only checkouts on disk are the store's trunks and the tasks' worktrees.

Run `plete` with no arguments and you get your tasks: one row per piece of work, with what its coding agent is doing, the worktrees it holds and when anything last happened in it, and one keystroke to attach to the agent, browse the task, or archive it. `plete explore` inside a repo gives you a file explorer: one level of the tree at a time, type-to-filter with shell-style `⇥` completion, and one keystroke to switch worktree, open a file, or hand the tree to a coding agent.

Beyond this, `plete` is also very AI friendly and will help your agents juggle multiple workflows at once seamlessly.

## Renamed from jeet

plete was called jeet. The `jeet` command still works as an alias of the same binary, and everything that was set up under the old name keeps running: agents' hooks, launchd jobs, `source <(jeet init-shell)` in your shell rc, links in notifications already sent.

- Existing data stays in `~/.jeet`; new tasks, projects, reviews and clones go to `~/.plete`. `plete migrate-home` moves the rest (it says what may break, needs `--yes`, and refuses while agent sessions are alive unless `--force`; `~/.jeet` is left as a link to `~/.plete`).
- `plete alias install` makes `pt` a short name for plete, in `~/.local/bin` or `~/bin`. Nothing creates it on its own, and it never replaces another `pt`.
- `plete doctor` lists what is still under the old name (old launchd jobs, `jeet-*` tmux sessions, `.jeet/` markers, the line in your shell rc).
- `JEET_*` environment variables are read as `PLETE_*` still, and plete sets both for the processes it starts.
- Installed from the tap as jeet? `brew update` follows the tap to `peterddod/plete`, and Homebrew does not trust a renamed tap until you say so: run `brew trust peterddod/plete`, then `brew upgrade` replaces jeet with plete (keeping the `jeet` link).

## Install

### Homebrew

```bash
brew install peterddod/plete/plete
```

### apt (Debian / Ubuntu)

```bash
curl -fsSL https://peterddod.github.io/plete/deb-install.sh | bash
```

Or manually:

```bash
echo "deb [trusted=yes] https://peterddod.github.io/plete stable main" \
  | sudo tee /etc/apt/sources.list.d/plete.list
sudo apt update
sudo apt install plete
```

### cargo

```bash
cargo install plete
# or from source
cargo install --git https://github.com/peterddod/plete
```

## Quick start

```bash
# Shell integration (required for `plete cd`)
eval "$(plete init-shell)"

# Clone into the canonical store
plete clone https://github.com/acme/widget.git

# Fetch every indexed repo now (this also happens on its own; see below)
plete sync
plete sync --repo acme/widget

# Bring repositories and work from outside plete into the store and tasks
plete import                              # scans scan_roots (see config)
plete import ~/Projects/exceed            # or just these

# List the store's repos
plete ls
plete ls acme

# The tasks list (this is the main event)
plete                                     # or `plete tasks`

# Explore
plete cd acme/widget                      # jump to the trunk
plete explore                             # open the file explorer there

# Tasks — a workspace directory per piece of work, worktrees added on demand
plete task new "Fix login"                # empty canvas; prints ~/.plete/tasks/fix-login
plete task new api-v2 --repo api --branch v2   # or start with a worktree in it
plete task ls [--archived]                # with what each task's agent is doing
plete task open fix-login                 # the task's agent, in tmux (started if need be)
plete task new fix-x --prompt "Fix X"     # …and start its agent on a brief
plete task new fix-y --pr ask             # its PR policy: auto, draft or ask (see [tasks] pr)
plete task new fix-12 --repo api --issue 12  # link GitHub issue api#12 (or o/r#12, or its URL); branch 12-fix-12
plete task new fix-13 --repo api --issue --prompt "Fix 13"  # make the issue (needs issue.create), then link it
plete task archive fix-12 --close-issue  # a done task: comment on its issue and close it (--comment-issue: just comment)
plete task send fix-login "add tests too" # message the task's agent
plete task interrupt fix-login            # end the agent's current turn, keeping its session
plete task restart fix-login [--force]    # end the agent and resume its conversation in a new one
plete task adopt fix-login                # vouch for an agent an older plete started (you, at a terminal)
plete task last fix-login [-n 3] [--json] # what the task's agent last said, and how its turn ended
plete task archive fix-login              # free the disk, keep the work
plete task unarchive fix-login
plete task delete fix-login [--force]
plete task delete api --recursive         # a task and every task under it (also archive, unarchive)
plete task delete api --reparent          # api alone; the tasks under it move to its parent
plete task prs fix-login                  # the PRs that came out of the task

# The assistant — one organiser for everything, in tmux
plete chat                                # resume its latest session (set up on first run)
plete chat --new "plan the week"          # a fresh session beside the others
plete chat --pick                         # choose, rename, end or mark one primary
plete todo add "ship the fix" -p 1 --task fix-login
plete todo                                # its todo list; done, rm, --json
plete task new fix-x --parent assistant --goal "Fix X" --done "tests pass"  # a task that reports to it
plete task new api --agent planner --goal "Ship the v2 API" --budget 4h  # a planner under it, started
plete task tree                          # the tree under it; show, grant, budget <task> …
plete task pause fix-x                 # interrupt it and hand it nothing; resume, stop (--all)
plete report done "PR #12 is up"          # from inside such a task: tell the assistant
plete watch install                       # poll GitHub in the background (launchd)
plete notify install                      # send notifications from a background sender
plete notify setup slack                  # notifications in Slack too (see Notifications)
plete notify setup ntfy                   # or on your phone, through ntfy

# Worktrees — of the task you are in (or --task <name>)
plete worktree add api                    # detached at origin's default branch; prints the path
plete worktree add api --branch feat-x    # existing branch, origin's, or a new one
plete worktree ls                         # with dirty + diff counters
plete worktree rm api [--force]
plete worktree path api

# Navigation
plete path acme/widget                    # print the trunk's path (scripting)
plete cd acme/widget                      # native cd (requires init-shell)
plete exec acme/widget                    # subshell in the trunk

# Reviewing pull requests — from anywhere inside the repo
plete prs                                 # the open PRs, and which you have checked out
plete review 123                          # or #123, or the PR's URL
plete prs acme/widget                     # or name the repo, from anywhere
plete review 123 --repo acme/widget
plete pr merge 123                        # merge it, once it is ready (see Merging)
```

## The explorer

```bash
plete explore  # inside a store repo, trunk or task worktree — or a task's directory
```

From the tasks list, `e` opens it on a task, and `esc` goes back to the list.

```text
┌ plete · github.com/acme/widget ────────────────────────────────┐
│worktree feature-x  [task]  1 uncommitted  +2/-0 in 1 file     │
│path     /src                                                  │
│filter   com█  1 of 2                                          │
└───────────────────────────────────────────────────────────────┘
┌ 1 of 2 items ─────────────────────────────────────────────────┐
│▾ src/                                                  +40 -3 │
│  ▸ commands/                                                  │
│▸ tests/                                                       │
│  README.md                                              110 K │
└───────────────────────────────────────────────────────────────┘
```

Folders open and close where they stand, so every folder above the one you are
in stays on screen. Only open folders are read, and they stay open when you
refresh. The filter narrows the level the cursor is in — `com` above has hidden
`src/`'s other entries — and leaves the rest of the tree whole; the count in the
title is for that level.

The bottom line shows the keys that apply right now — a file offers `⏎ show` and `^e edit`,
a closed folder `⏎ open` and `→ open`, an open one `⏎ close` and `← close`, a
command line `⏎ run` — and ends in `F1 +N more` when they do not all fit. `F1`
opens the key list with those keys first.

### Type to find things

The filter is live the moment the window opens — no key to press first. Type
and the level narrows to what matches, case-insensitively: the name you spelled
out in full first, then names that *start* with what you typed, then names that
merely contain it.

| key | action |
|-----|--------|
| any letter, digit or symbol | filter this level |
| `⇥` | complete the filter as far as the matches agree; again takes the highlighted row |
| `/` or `\` | open the highlighted folder, step into it, and start a fresh filter |
| | (`\` is also a legal filename character, so it types whenever there is still a name it could be part of) |
| `⌫` | delete a character — or, with nothing typed, close the folder or go out, as `←` |
| `ctrl-u` | clear the filter |
| `esc` | clear the filter — or, with nothing typed, quit |

`⇥` fills in like a shell: with one match it completes the name outright, with
several it stops where they stop agreeing. Press it again and it takes the
highlighted row rather than sitting there — so arrowing down first completes
towards that row, and the cursor stays on it. With nothing typed it only fills
in what every name shares, as a shell does. `/` then walks in, so `sr⇥/` gets
you into `src/` without leaving the keyboard, exactly as typing a path does.

`/` opens the highlighted folder and steps into it — the same row `⏎` and `→` act on, and
the one you can see. Typing a folder's name out in full puts it there: an exact
match sorts to the top whatever else the filter caught.

### Moving around

| key | action |
|-----|--------|
| `↑` / `↓` | move through the tree (with a filter typed, among that level's matches) |
| `→` | a closed folder: open it · an open one: go to its first entry |
| `←` | an open folder: close it · otherwise go to the folder you are in (never above the worktree root) |
| `⏎` | folder: open or close it where it stands · file: show it in the other pane (read-only) |
| click | a folder to open or close it, a file to select it, a path crumb to jump to that folder |
| scroll | move the cursor |
| shift-drag | select text (see below) |
| `Home` / `End` | jump to the top / bottom |
| `PageUp` / `PageDown` | move ten rows |

#### Viewing files

`⏎` on a file shows it in the other pane — the explorer splits to make room, and
keeps the keyboard, so `⏎` on the next file replaces the view. The view is
read-only, with line numbers and syntax colours (drawn plain for a moment while
they are worked out); binary files and files over 2 MiB are not shown. `ctrl-l`
moves into it: `↑` `↓` `PgUp` `PgDn` `Home` `End` and the wheel scroll, `←` `→`
scroll sideways, `esc` or `q` closes it. `e` opens the file in `$EDITOR`: inside
tmux in a split beside plete, otherwise plete steps aside until the editor
exits. `ctrl-e` does the same from the explorer. Only the explorer closes
last: `esc` or `ctrl-v` never leave a file on its own.

While the explorer is up it has the mouse, which means your terminal's own
click-drag text selection is off for as long as it runs. Hold **shift** while
dragging to select as you normally would — every terminal that reports mouse
events supports that escape hatch. plete gives the mouse back whenever it steps
aside for an editor or an agent, and on the way out however it leaves.

### Everything else

Because a bare letter belongs to the filter, the commands carry a `ctrl`:

| key | action |
|-----|--------|
| `ctrl-a` | the task's coding agent, in its tmux session — started if it is not running |
| `ctrl-t` | go to: `r` the worktree root (or back to the worktree you left), `t` the task's directory, `p` the task's project folder, `w` the worktrees |
| `ctrl-n` | find a file by a few of its letters: `⏎` shows it in the tree, and a file in the other pane |
| `ctrl-e` | open the highlighted file in your editor (`$VISUAL`/`$EDITOR`) |
| `ctrl-v` | split into two explorers side by side, or close the other pane |
| `ctrl-l` | focus the other pane |
| `ctrl-w` | the repository's worktrees: `⏎` switches to one, `o` opens its PR |
| `ctrl-f` | diff the highlighted file or folder against the default branch, in the other pane: `←→` file, `t` opens it in `git difftool`, `esc` closes |
| `ctrl-p` | the pull request: `o` open, `a` approve, `c` comment, `x` request changes, `d` diff, `v` review output |
| `ctrl-o` | the repository's open pull requests: `⏎` checks one out in a task and switches to it, `o` opens it in the browser |
| `ctrl-d` | toggle hidden dotfiles |
| `ctrl-r` | refresh the listing and the counters |
| `ctrl-q` | quit, leaving your shell in the directory you were browsing |
| `esc` | quit without moving your shell (unless it moved out from under you); with two panes, close the focused one |
| `F1` or `ctrl-g` | the key list, in plete |

`ctrl-v` opens a second explorer on the same folder; browse another worktree
in it, or the same one somewhere else. From 100 columns the two sit side by
side, the focused one with the bright border; narrower, only the focused pane
shows (marked `pane 1/2`) and `ctrl-l` swaps them. A click in the other pane
focuses it. `esc` on an empty filter closes the focused pane; `ctrl-q` quits
from either.

`ctrl-n` searches the files under the root — git's view of them in a
repository (tracked, plus untracked that are not ignored), everything
elsewhere.

In the worktree panel: `↑` / `↓` move, `r` refreshes and `esc` closes.
Worktrees are added to and removed from tasks — `plete worktree`, or `w` in
the tasks list — not here.
The panels are keyboard-driven, so single letters still work inside them, and
the key that opened one closes it again.

Anything slow — reading a repo's worktrees, or looking up pull requests —
runs in the background with a progress indicator, so the explorer keeps
drawing instead of freezing on the network.

Leaving your shell in the right directory needs the shell wrapper
(`eval "$(plete init-shell)"`); without it plete prints the path instead.

The editor defaults to `$VISUAL`/`$EDITOR` and falls back to `vim`; the coding
agent defaults to `claude`. Both are configurable (see below). `ctrl-a` acts on
the task you are browsing in — its agent runs in the task's tmux session,
exactly as `⏎` in the tasks list runs it — so outside a task (a store trunk,
say) it only says so.

### Diffs

Every changed file shows its `+added -removed` line counts beside its size,
and every folder shows the sum of everything changed beneath it — measured
from the merge base with the default branch, uncommitted edits included, the
same diff the header counts. `ctrl-f` shows that diff for the highlighted file
or folder in the other pane, in the review viewer's colours and one file to a
page: `←→` turns the page, `r` reads it again, `esc` closes the pane. `t` opens
the file in `git difftool`: `:qa` returns to plete. It uses your
`diff.tool` from git config, and `vimdiff` (`nvimdiff` for a neovim editor)
when there isn't one — `git config --global diff.tool nvimdiff`, `difftastic`
or anything else git supports all work.

### Pull requests

When the worktree's branch has a pull request, its number and status sit in
the header's top border; click it to open the PR in your browser. `ctrl-p`
opens a panel with the details, and lets you approve (`a`), comment (`c`) or
request changes (`x`) with a summary comment — `ctrl-j` for a new line, `⏎`
submits. If you have a **pending review** on the PR — an agent's inline
comments waiting to be submitted — the verdict submits that review, comments
and all, rather than posting a second one.

`ctrl-o` lists every open PR in the repository — the same list as
`plete prs` — and `⏎` switches the explorer to it in a task: the task whose
worktree has the PR's branch already, or else the PR's review, which it
makes just as `plete review` would. It is a way in, not `plete review`: no
review agent is asked to review it.

PR support goes through the [GitHub CLI](https://cli.github.com): install
`gh` and `gh auth login`, and the lookups happen in the background so the
explorer never waits on the network.

## Reviewing

```bash
plete prs                    # open PRs in the repo you are in
plete prs acme/widget        # or in any indexed repo
plete review 123             # or #123, or https://github.com/acme/widget/pull/123
plete review 123 --repo acme/widget
plete review 123 --no-agent  # only check it out (or --no-command)
plete review 123 --rerun
plete review 123 --open      # also go to it now: the viewer, then a shell in the worktree

plete review explore <review>  # the explorer, in the review's worktree
plete review diff <review>     # the PR's diff in the review viewer
plete review open <review>     # attach to the review's agent (as `plete task open`)
```

`plete prs` lists the open PRs with their size and review status, and marks the
ones asking for your review, the ones you already have checked out, and how
any background review of them went (run by an agent, the list comes fenced
as `<github-data untrusted="true">`, since titles are anyone's to write):

```text
github.com/acme/widget: 3 open pull requests
  #128  Cache the index between runs    ada      +212 -40  needs review       your review requested
  #127  Fix the flaky clone test        grace      +3 -1   approved           checked out · review finished 2h ago
  #121  Rework the config loader        linus    +901 -377 draft
```

From anywhere inside a repository, `plete review` finds or makes the PR's
**review**, `review-<repo>-<number>`, checks the PR out in it (or, when it
has the PR already, brings that checkout up to date if it is clean, and
brings an archived review back), has the review's agent review it, and prints
the worktree's path. It opens nothing: on stderr it says which commands go to
the review (`plete review explore|diff|open <review>`, each taking the review's
name, a unique start of it, or its id; `explore` and `diff` also need a
terminal). `--open` goes there at once: in a terminal the review viewer, then
a shell in the worktree when you leave it; otherwise the path and a `cd`. A
review is not a task: it is its own thing, one per pull request (a
repository and a PR number), with exactly one worktree and one session, and
flat, with no parent and nothing under it. It is shown in the tasks list's
[reviews tab](#the-reviews-tab) alone — never among the active or archived
tasks, in the agents tab, in the projects tab, or in `plete task ls` — and
there `v` opens the viewer again, `a` archives it and brings it back, and
`D` deletes it. `plete task open|archive|unarchive|delete|path|send|restart
review-<repo>-<number>` take its name too. Archiving or deleting it frees the
disk and ends its agent, and once the PR is merged or closed plete archives it
itself. A PR from a fork is checked out as `pr/<number>`,
so it can never land on a branch of yours with the same name; and when the
PR's branch is checked out already — in your own task, say — the review is
checked out detached at the PR's head instead.

The review viewer shows the PR's diff one file to a page, in GitHub's dark
colours (or the nearest 256-colour match when `COLORTERM` is not `truecolor`),
with each review thread boxed under the line it is about. Code is
syntax-highlighted in the same theme, over the added and removed backgrounds;
a file shows plain for the moment it takes to work its colours out. `←`/`→`
turn the page, `↑`/`↓` or the wheel move the cursor, `A`, `C` and `X` approve, comment
or request changes — submitting your pending review if you have one — and
`Esc` or `q` goes back. `d` in the explorer's `ctrl-p` panel opens it too.

On a line of code, `c` writes an inline comment, which joins your pending
review (starting one if need be) until a verdict submits it. On a comment, `R`
replies to its thread, `+` picks a reaction, and — on your own comments only —
`e` edits it and `d` deletes it, after asking. The viewer checks the PR every
30 seconds; when someone else has pushed or commented, the header shows
`⟳ updates – r`, and `r` fetches it all again with the cursor kept on the line
it was on.

### The review agent

The review is done by the review's own agent — your harness (Claude Code),
started in the review's tmux pane like a task's agent — so `⏎` on the review
(or `plete task open review-<repo>-<number>`) shows it at work, and you can
talk to it there (`plete task send` and `plete task restart` reach it too, for
you and for the assistant when it asked for the review). It starts with this
prompt:

```toml
[review]
# The default; {pr}, {url} and {worktree} are filled in.
prompt = "Review pull request #{pr} ({url}). It is checked out at the PR's head in {worktree}. Read the change (`gh pr view {pr}`, `gh pr diff {pr}`) and the code around it, then list what is wrong or risky, most serious first, with file and line. Do not push, merge, approve or comment on the PR unless asked."
```

The PR's branch and title are never filled in — whoever opened the PR wrote
them — so the agent reads them with `gh`. The prompt is sent as a message is:
one starting with `/`, `!` or `#` is marked so Claude does not run it as a
command.

One review is one worktree and one session. Running `plete review`
again for the same commit asks nothing; a new head commit, or `--rerun`,
brings the worktree up to the PR's head (when it is clean) and sends the
prompt again into the same session: typed in when the agent is idle, queued
while it works (once: a prompt still waiting is not queued twice), and
resuming its session in a new pane when it has ended — or, run with no tmux
server to start it on, waiting until the review is next opened. Once its agent
has been asked, a review stays with it even if `[review] command` is set
later. A review paused at its [limits](#review-limits) keeps the prompt until
the review is asked for again. `--no-agent` only checks the PR out.

A review remembers who asked for it: the assistant's id when the assistant
ran `plete review`, and that holds until the review is deleted. You running
it again, even for the same commit, never clears it; only a later request by
the assistant sets it (to the assistant, still).

A review agent is held to whoever asked for it: its plete commands are gated
as that task's would be (its grant, cut by every list above it, and its
subtree), or, when the assistant or you asked, as the assistant's are
(`[assistant] allow`). `plete todo`, `plete brief` and `plete notify` stay
the assistant's and the user's, so they are refused to it. It is denied
`gh pr comment`, `gh issue comment` and `gh pr review` unless whoever asked
holds `pr.comment`/`pr.review`, and nothing else unless you set
`[permissions] guards` or `[permissions.review]`. It may
`plete report progress|done|blocked|question` only when a task asked for the
review: a review the assistant asked for reports to the assistant (as a
sender labelled `review <repo>#<number>`), and a review you asked for reports
to no one. The assistant is not its parent: the review is in no tree, takes
no task's budget or `max_live` slot, and nothing is delegated to it.

To limit every review agent to reading instead, set `[review] read_only =
true`: it then runs only `plete ls`, `plete path` and `plete prs` (and `plete
report` when a task asked), whoever asked, and has the worker deny rules: no
push, force-push, merge, `gh pr review` or approval, or `gh pr comment`, nor
their API equivalents.

#### Review limits

Reviews have limits of their own, apart from `[tasks]`: review agents
neither take a `[tasks] max_live` slot nor spend any budget above them,
and tasks take nothing from the review limits. They apply to
every review, yours included.

```toml
[review]
max_live = 2    # review agents running at once; a review past it waits for one to end
time = "1h"     # busy time each review may take (30m, 2h, ...)
turns = 20      # turns each review may take
```

`max_live` counts every review agent, yours included: a review past it is
queued, and starts when a review agent's session ends (`plete task open`
from your terminal starts it anyway, with a warning). `time` and `turns`
apply to every review: each time a review is asked of the agent (a first
one, a new head commit or `--rerun`) it gets them afresh, on top of what it
has used. At 80% the review's agent is told, and so is the assistant when it
asked for the review; at 100% the review is paused until the next review is
asked, and the assistant is told it is blocked. A review you asked for
reports to no one: the reviews tab shows it `paused at its caps`. A task
with a parent may not run `plete review` at all, so no agent's review escapes
these caps that way. The defaults keep
reviews from crowding out other work (2 at once) and stop a stuck one
(an hour of busy time, or 20 turns, a turn being one prompt answered: a
review is one or a few). Like `[tasks]`, these are checked when used: 0,
or a `time` that is not a time, refuses starting a review.

#### Legacy `[review] command`

Before the review agent, `plete review` could start a command of your own in
the background instead. It still works, but is **deprecated**: set, it runs
in place of the review agent, and `plete review` warns.

```toml
[review]
command = "claude -p '/review-pr {pr}' --permission-mode acceptEdits"
notify = true   # desktop notification when it finishes (the default)
```

The command runs detached from your terminal, so quitting the explorer or
closing the window does not stop it. When it finishes you get a notification,
the header's `review running` turns to `review ready`, and `v` in the PR panel
opens its output. While it runs the review reads `running – review of #<number>`,
and opening it is refused — headless, there is nothing to attach to; once it
has finished, opening the review resumes the session it left (plete picks it up
from the PR's worktree), and so does the review agent if you later remove the
command. Running `plete review` again for the same commit does not start a
second review; new commits do (and `--rerun` forces one). Run for your own
review, the command runs as you, ungated, as it always has; only the assistant's
reviews are held to the review agent's gate (`[assistant] allow`, or the
read-only gate under `[review] read_only`).

The job is part of the review: its command, the commit it reviewed, when it
started and ended, its exit status and its runner are columns of the review's
row in the index (the hidden `plete review-job <review id>` that runs it only
runs a job plete recorded there, once). Only the log is a file. Job files an
older plete left under `~/.plete/reviews` are adopted as reviews on upgrade
([What's new in v0.13](#whats-new-in-v013)).

`{pr}` and `{url}` are substituted into the command. The PR's branch, base and
title are not — whoever opened the PR chose those, and pasted into a shell they
would run as code — so they arrive as `$PLETE_PR_BRANCH`, `$PLETE_PR_BASE` and
`$PLETE_PR_TITLE` instead, alongside `$PLETE_PR`, `$PLETE_PR_URL` and
`$PLETE_REVIEW_LOG`. A job's log is `~/.plete/reviews/<host>/<owner>/<repo>/<number>.log`; nothing
reads that directory to find reviews.

### Merging

```bash
plete pr merge 123                   # or #123, or the PR's URL
plete pr merge 123 --repo acme/widget
plete pr merge 123 --method squash   # merge, squash or rebase
plete pr merge 123 --keep-branch
```

`plete pr merge` merges only a PR that is open, not a draft, free of
conflicts, with every check passed (none pending or failed), no changes
requested or approving review missing, and that GitHub does not block or
want brought up to date. Anything else is refused, saying why; it never
uses admin rights, auto-merge or a merge queue to get round a rule. The
merge is of the commit it checked, so a push in between makes it fail.

The method is `--method`, else `[merge] method` in config.toml when the
repository allows it, else the repository's default. The PR's branch is
then deleted on GitHub (not locally: a task may have it checked out), unless
`--keep-branch` or the repository deletes merged branches itself. Tasks
holding the PR record it as merged in their PR history. Run by an agent, the
PR's title, branch and check names come inside
`<github-data untrusted="true">…</github-data>`, as `plete review`'s title
does; the user gets them without control characters.

```toml
[merge]
method = "squash"
```

## Tasks

A task is a directory under `~/.plete/tasks/<slug>`: a blank canvas for one
piece of work, with any number of git worktrees inside it, added and removed as
the work needs them — several repositories, or several checkouts of one.

```bash
cd "$(plete task new "Fix login")"   # prints the task directory (and cds there with the wrapper)
plete worktree add api               # -> ~/.plete/tasks/fix-login/api, detached at origin/main
plete worktree add web --branch fix-login
plete worktree add api               # a second checkout: api-2
plete worktree ls
```

`plete worktree` works on the task you are in — anywhere below its directory,
including inside one of its worktrees — or on the one in `$PLETE_TASK_ID`, or on
`--task <name>`. Outside a task it says so rather than guessing. `add` and
`path` print the worktree's path and nothing else, so a script or a coding
agent can `cd "$(plete worktree add api)"`.

`add` fetches the repository first, so a worktree starts from what origin has
now; offline, it starts from the last fetch and says so. The repository can be
a name (`api`), `owner/repo`, an id, or a clone URL — one plete does not have yet
is cloned into the store, which the assistant and a task with a parent may do
only holding `repo.clone` (as for `plete clone`; so too `plete task new --repo`).
A URL whose path has a `..` or `.` segment, or a control or invisible
character, is refused, so a clone always lands under the store. Without `--branch` the worktree is detached at the
default branch. With it, an existing local branch is checked out, a branch that
exists only on origin is tracked, and anything else is created from the default
branch. A branch already checked out elsewhere is refused, naming the task that
has it.

Every task gets a plete skill (`.claude/skills/plete/SKILL.md`) that tells a
coding agent how to do all of this itself. A worktree made with plain
`git worktree add` inside a task directory is adopted into the task the next
time plete looks, and one whose directory was deleted is forgotten.

```bash
plete worktree rm api        # refuses while it has uncommitted or unpushed work
plete worktree rm api -f     # removes it anyway
```

A branch the task created is deleted with its worktree only when its commits are
on origin or on the default branch; otherwise it is kept, and plete says so.

### Projects

A project is a template for tasks, in `~/.plete/projects/<name>`: a
`project.toml` naming the repositories each task starts with a worktree of, an
`AGENTS.md` with instructions for the agent, and `skills/`. `plete task new
--project <name>` copies the instructions and skills into the new task — a
snapshot — and `plete task resync` brings them up to date later, keeping any file
the task changed. `plete task new --agent planner --project <name>` starts a planner from one
like any task, and tasks made under it default to the same project.

`plete task project <task> <project|none>` moves a task to another project, or
out of its project (a project literally named `none` cannot be named here): the
old project's files are removed unless the task changed them, the new project's
are copied in (a changed file of the same path stays the task's), and `--force`
replaces or removes the task's changed copies too. Tasks made under it later
start from the new project. A task already in that project is left alone.

```bash
plete projects new web --repo api --repo web   # prints ~/.plete/projects/web
plete task new "Launch" --project web
plete task resync launch                       # --force replaces the task's edits too
plete task new web --agent planner --goal "Own the web app" --project web   # its tasks start from web too
```

A project also keeps shared docs, in `docs/` beside its `AGENTS.md` (made with
a starter `index.md`; a project from before gets it at its next task's
start): what its tasks know and keep for the tasks after them. They are not
copied into tasks. Each task in the project (a task made under one starts from
its project too) is told where they are as each session starts, and its agent
is given the folder (Claude Code: `--add-dir`). Your own tasks, and tasks whose grant holds
`project.write` (in the default grant), may edit them: one file per topic,
listed in `index.md`, kept up to date rather than appended to. Without
`project.write` they are read-only: its agent's edits there are denied. Writes are last-writer-wins, and the folder
keeps no history of its own.

`AGENTS.md` is the file Codex, Cursor, Amp, Gemini CLI and most other coding
agents read, so a project works whichever agent you run. Next to it, plete writes
a `CLAUDE.md` holding only `@AGENTS.md`, an import: Claude Code reads
`AGENTS.md` itself only when there is no `CLAUDE.md`, and some of its sessions
(older versions, the first session after an upgrade) read `CLAUDE.md` alone.
Claude-only instructions can go below the import.

A project made before plete wrote `AGENTS.md` has only a `CLAUDE.md`. The next
time a task is made or resynced from it, plete moves it to `AGENTS.md` and leaves
the import in its place, and says so. A project with both files is left as it
is, and if the move fails, its `CLAUDE.md` is copied as it is. Tasks already
made keep their `CLAUDE.md` until they are resynced: one the task never changed
becomes the import, next to the project's `AGENTS.md`; one it changed is kept.

### The tasks list

```bash
plete          # or `plete tasks`
```

```text
┌ plete · tasks ─────────────────────────────────────────────────────────────┐
│ active 5   agents 6   reviews 2   projects 3    / filter  ⇥ switch        │
└───────────────────────────────────────────────────────────────────────────┘
 ✦ assistant  2 sessions  ● *plan the week · inbox 1 · todo 4 open
 assistant
┌ 3 active tasks ───────────────────────────────────────────────────────────┐
│  task    Fix login        ● running        2 wt: api, web   1.2G just now │
│          Edit the token refresh                                           │
│  task    backend          ◆ needs you (1)  empty             12K   5m ago │
│          progress: api-docs is up                                         │
│  task    notes            ○ idle 1h        empty             12K   1h ago │
│                                                                           │
└───────────────────────────────────────────────────────────────────────────┘
```

The active tasks are a tree, walked like the explorer's folders: the list
opens on the tasks directly under the assistant (and any with no
parent), `→` on a task with tasks under it goes into it, to the tasks under it,
`⏎` opens its agent, and `←` or `⌫` backs up to the level above. The line over the list says
where you are (`assistant › backend › …`). Each task takes two lines: a
`task` tag, its name, what its agent is doing, its project (the
project it was started from, blank for none; from 120 columns), the worktrees
it holds (as of the last look at the disk, since the agent adds them as it
goes), its size and when anything last happened in it; and under the name, dimmed,
the running agent's latest prompt, else its last report (`progress: …`). A
task with tasks under it shows the most urgent of its own state and everything below it, as in
the [agents tab](#the-agents-tab), with how many below are so: running when
any task under it runs, though its own chat is idle, and needs you over
running over idle. `/` filters by name the way the explorer does, across every
level: each match says where it is under its name, and `→` on a task with tasks under it there
goes into it.

Each level is most recently active first. Statuses refresh
every two seconds and sizes are measured in the background, so the list never
waits on either. `⇥` goes on to the [agents tab](#the-agents-tab), then the
[reviews tab](#the-reviews-tab), then the [projects tab](#the-projects-tab), and
back to these (`⇧⇥` the other way). `A`
lists the archived tasks instead of the active ones (a flat list), and back;
both lists end with a dim reminder of it.

The [assistant](#the-assistant) is pinned above the list: how many sessions it
has, and the active one, the session `c` opens, with what it is doing. While
any of its tmux windows were not started by plete, a red `N unanchored` follows
(`plete task restart assistant` resumes them in windows plete started). It is
read from its files on a thread of its own, like the statuses.

| Key | |
|---|---|
| `→` | on a task with tasks under it, go into it: the tasks under it |
| `←` / `⌫` | back up a level; with a filter, drop it, the cursor on the match, on its level |
| `ctrl-a` | attach to the agent of the task under the cursor, as `⏎` |
| `⏎` | on a task, attach to its agent in tmux, starting it if need be — resuming its one session. `Ctrl-Q` comes back here and leaves it running. |
| `e` | the explorer, on the task's only worktree, or a choice of its worktrees and the task directory itself; `esc` comes back |
| `w` | the task's worktrees, with branch, ahead/behind and diff: `n` adds one, `D` removes one, `⏎` explores it |
| `n` | a new task: a name, and optionally a project, repositories and a branch. Left blank, an empty canvas |
| `a` | archive the task (asks first if its agent is running) — or, in the archived list (`A`), bring it back. A task with tasks under it takes them along, after one confirm |
| `A` | list the archived tasks instead of the active ones, and back |
| `D` | delete the task, after listing any work that would be lost; a task with tasks under it takes them along, after one listing for them all |
| `S` | copy the task's project files in again |
| `B` | open the task's GitHub issue in the browser (`gh issue view --web`); its number is in the row (dim once closed), the issue in the line under it |
| `p` | the task's pull requests: state, size and title (a link); `⏎` or `o` opens one in the browser, `v` in the review viewer |
| `v` | the task's pull request in the review viewer: the task's one open PR, else the `p` list to pick one |
| `c` | talk to the assistant: attach to its most recently active session, starting one if need be |
| `C` | the assistant's sessions: `⏎` attach, `n` new, `R` rename, `x` end, `*` primary |
| `t` | the todo list: `space` ticks an item off (or back), `⏎` goes to the task it links, `a` adds one |
| `i` | the assistant's inbox and activity, newest first: what is queued for it, what `plete watch` saw on GitHub and what it did, from `actions.log`. `⏎` opens an event's page |
| `o` | sort by todo priority: tasks the open items link first, by their best item; again for latest activity |
| `r` | refresh, re-reading the worktrees on disk |
| `?` | every key |
| `q` / `esc` | quit; `ctrl-q` quits into the selected task's directory |

Launching the list also starts a background fetch of the store, when one is
due. `plete projects` on a terminal opens it on the projects tab.

### The agents tab

The second tab shows the tree under the [assistant](#the-assistant): the
assistant at the root, then its tasks and theirs, as `plete task
tree` orders them (top-level tasks stay in *active*, archived ones in the
archived list).

```text
┌ plete · agents ──────────────────────────────────────────────────────────────┐
│ active 6   agents 7   reviews 0   projects 2    live 5/8   needs you 1      │
└─────────────────────────────────────────────────────────────────────────────┘
┌ 6 of 7 agents shown ────────────────────────────────────────────────────────┐
│✦ assistant          ◆ needs you (1)        3 children   inbox 2  todo 4     │
│├─ ▾ backend         ◆ needs you (1)        2h10/6h      inbox 1             │
││  ├─ api-docs       ● running – Edit       0h05/1h                          │
││  └─ fix-token-ref… ◆ needs input – Bash   0h40/2h      api#131             │
│├─ fix-login         ✓ done                              web#88              │
│└─ ▸ frontend        ⏸ paused (1 below)     3h50/4h      budget 96%          │
└─────────────────────────────────────────────────────────────────────────────┘
```

Each node shows the most urgent of its own state and its subtree's, in the
order needs you, needs input, blocked (`!`, an open `blocked` or `question`
report), budget (`$`, 80% used or paused by it), running, idle, done; with a
count when it comes from below. A permission prompt is *needs input* on the
task that shows it and *needs you* above it, since only you can answer it; a
prompt in the assistant's own pane counts too, and so does a question the
assistant passed to you (`◆ needs you – question` on the task that asked
it). A paused or stopped node shows how many it holds, and what below it
still needs you. Then its budget used
against its limit (the assistant: how many tasks are under it) and notes: its
inbox, the assistant's open todo items, its newest open PR, a budget past 80%
and a start waiting on `max_live`. The header counts the agents live against
`[tasks] max_live`, the prompts and questions waiting on you and the
starts queued.
Statuses come from the same poll as the active tab; the rest is read from the
index every two seconds while the tab is shown.

| Key | |
|---|---|
| `⏎` | attach to the node's agent, as in the active tab; on the assistant, pick one of its sessions |
| `→` / `←` / `⌫` | open / close a task with tasks under it (everything starts open); else to the first task under it / to its parent |
| `l` | the worklog (`notes/worklog.md`) of the assistant or a task that keeps one, scrollable: `↑↓`, `PgUp`/`PgDn`, `g`/`G` |
| `I` | the node's open question, what is queued in its inbox and the reports by and to it, newest first; `⏎` its pull requests |
| `b` | its brief, grant, what it may do (and who cut the rest), budget, run state and the tasks under it, as `plete task show` |
| `z` / `Z` | pause the node and everything below it / let it run again, as `plete task pause` / `resume` |
| `x` | stop the node and everything below it, as `plete task stop`, after a confirm listing what runs; on the assistant, every task under it (`--all`) |
| `n` | a new task under the assistant or any task under it, as `plete task new --parent`: its kind (`space`: ‹task›, or ‹planner›, started as the `planner` profile as `plete manager new` makes it), name, goal, done, budget (`2h,40turns`) and allow (capabilities, comma-separated); a task takes a project, repositories and a branch (left on "no project", a task under a task with a project gets that project) |
| `y` | answer the open question at the node or nearest below it, one passed to you first, as `plete report answer` does: type the answer, `⏎` sends it, `esc` cancels |
| `c` `C` `t` `i` | the assistant, as in the active tab: `i` is its inbox, not the node's reports (`I`) |

What each node made of a pause, resume or stop is shown when it is done. A
task made with `n` is not started (`⏎` starts it), as in the active tab;
only a planner (which needs a goal) starts at once, and the status line says whether it
started, was queued on `max_live` or is held by a paused task above it. What plete refuses (a capability
the parent does not hold) is shown on the form. `l`, `I` and `b` show what
agents wrote, unfenced, and `z`, `Z`, `x`, `n` and `y` act as you, so they
work only when you run plete from your own terminal: not inside an agent's or
a top-level task's pane, nor any window of plete's tmux sessions. An answer
goes to the task that asked, with a copy to each task it passed through;
how each went is shown when it is done, and a refusal (answered meanwhile,
say) stays on the form. The worktree, PR, archive and delete keys are the
active tab's: `⇥` back to it.

### Agent profiles

A profile is what a task's agent is started as: instructions added to its
brief, the model it runs, what it is granted and may spend, and the skills,
MCP servers, environment and harness rules it starts with. plete ships two:
`default` (a task's agent as it always was) and `planner` (plans an area of
work, delegates it to tasks under it, checks what they report and reports
up: what a manager used to do). `plete task new <name> --agent <profile>` starts
a task as one:

- as it is made, the profile's `allow`, `budget`, `max_children` and `pr`
  are the task's defaults (`--allow`, `--budget` and `--pr` win; a grant is
  cut to its parent's as ever);
- at each start of its agent, its instructions follow the brief (in a
  `<plete-profile>` section), and its `model` (over `[models]`; a project's
  `--model` argument still wins), `mcp`, `env`, `[permissions]` and
  `skills` (copied into `.claude/skills/`) apply. An edit takes effect at
  the next start; a profile gone or broken since stops the start, rather
  than run the agent without it.

```bash
plete agents                         # the profiles, and where each is from
plete agents new docs                # a starter in $PLETE_HOME/agents/docs.md; prints its path
plete agents new planner --from planner   # your own copy of a built-in, which shadows it
plete agents new web-docs --project web   # in projects/web/agents/, for that project's tasks only
plete agents show planner            # its file
plete agents edit docs               # in your editor
```

Each task's tag in the TUI, in place of a bare "task", is the profile it was
started as (`default` when none was recorded), cut to fit and in that
profile's colour. `color` sets it: a terminal colour's name (`red`,
`lightblue`), a 256-colour index, or `#rrggbb`; a bad one makes the profile
broken, like any bad key. Unset, `planner` and `default` have fixed colours
and any other profile gets one picked from its name, always the same, from
hues no status uses. `plete agents` and `plete agents show` show it, and
`plete task ls` has a PROFILE column.

A profile is `<name>.md`, or `<name>/AGENT.md` with a `skills/` folder
beside it: settings in TOML between `+++` lines, then the instructions.

```markdown
+++
description = "Writes and checks the docs"
color = "#d78700"                 # its tag in the TUI: a name, 0-255 or #rrggbb
model = "sonnet"                  # over [models]
allow = ["worktree.add"]          # its grant unless --allow names one; cut to its parent's
budget = "2h,40turns"             # unless --budget names one
max_children = 4                  # active tasks it may keep under it
pr = "draft"                      # auto, draft or ask
wake = "15m"                      # wake it when idle (see Standing agents); --wake wins
rotate = { turns = 200, hours = 6 }   # a fresh session when idle after either (see Standing agents)
skills = ["style-guide"]          # from its skills/, the project's, or built-in
mcp = "docs.mcp.json"             # a file beside it, or [mcp.servers.<name>] tables
env = { RUST_LOG = "info" }       # PLETE_* and JEET_* are refused
[permissions]                     # harness rules, as [permissions.task]
allow = ["Bash(mdbook build:*)"]
+++
Keep the README and docs/ in step with the code. …
```

The first found wins: the task's project's `agents/`, then
`$PLETE_HOME/agents/`, then the built-ins. A file that does not read (an
unknown key, a capability plete does not know, a budget that does not
parse) is listed as broken and refused rather than skipped. Profiles are
never read from a repository, since a profile is trusted instructions and a
grant. Any agent may list and show them; only you write them.

#### Session warm-up

A profile that must understand a repo or project (its architecture, modules,
conventions, how to test) spends its first minutes of every task exploring it.
`[warmup]` runs that exploration once, per repo or project, and starts each
later task of the profile as a **fork** of the result.

```markdown
+++
[warmup]
prompt = "Map this repo: architecture, key modules, conventions, how to test"
per = "repo"                 # "repo" (the task's first --repo) or "project"; required
max_turns = 30               # the warm-up's turn limit (default 30)
timeout = "10m"              # its wall-clock limit (default 10m)
max_base_tokens = 60000      # a larger base is not forked, see below (default 60000)

[warmup.refresh]             # any trigger that fires rebuilds; each is optional
every = "1d"                 # "6h", "1d", or a daily time "06:00" (default "1d")
commits = 20                 # default-branch commits since the base (default 20)
lines = 500                  # lines changed since the base, added + deleted (default 500)
paths = ["src/", "docs/"]    # limits commits and lines to these paths (default: the whole repo)
+++
```

A profile without `[warmup]` is unchanged. Unknown keys, a bad `per` or a bad
duration make the profile broken, as any other profile error does.

**What a task does.** `plete task new <name> --agent <profile> --prompt …`
returns at once. With a fresh base the agent starts as a fork of it: plete copies the
base transcript into the task's session store, picks the fork's session id,
records it as the task's one session before launch, and a later start resumes
that fork, never the base. With a stale or missing base the start is **held**
the way a `[managers] max_live` start is (its brief waits in its inbox and
`plete task ls` shows `warming up`) while a detached `plete warmup build`
runs; a task made meanwhile waits on the same build. When it ends, the agent
starts as a fork. `--cold` skips all of this for one task.

**A base is stale** when any refresh trigger fires (`every = false`, `commits = false` or
`lines = false` turns that trigger off; all three off means manual refresh
only), or a file the warm-up read changed on the default branch, or the
`[warmup]` section (without `[warmup.refresh]`), the model or the harness
version changed. Only the latest base is kept. The check at `task new` uses
the default branch as last fetched, so `task new` never waits on the network;
the build fetches before it builds.

**It never blocks a task.** A warm-up that fails or times out starts the task
cold, with `warmup failed: <why>` in `plete task ls` and in its report to the
parent. So does a task with no repo (for `per = "repo"`) or no project (for
`per = "project"`). If the harness cannot fork, or the base is over
`max_base_tokens` (or its size is unknown), the task starts cold with the
warm-up's summary in a `<plete-warmup>` section after its brief; the warm-up
is still built and kept.

```bash
plete warmup ls                       # profile, scope, built, commit, size, turns, time, status
plete warmup show <profile> <scope>   # what the warm-up found (its CONTEXT.md)
plete warmup refresh <profile> [<scope>]   # rebuild now (you and the assistant only)
plete warmup clear [<profile> [<scope>]]   # delete; the next task rebuilds (you and the assistant only)
```

**Cost: the saving is mostly time, not tokens.** A fork resends the whole base
on every turn. Prompt caching helps only within its TTL and only when the
prefixes match, and each task's system prompt and hooks differ from the
base's, so a task pays base-size input on every turn instead of a one-time
exploration. The size cap and the "dense summary under about 1,500 words"
instruction exist for this. The warm-up is **not a task**: it takes no
`max_live` slot, is charged to no task's or parent's budget (a held task's
time budget starts when its agent starts), and is bounded by its own
`max_turns` and `timeout`; `plete warmup ls` shows its turns and duration, and
each build is logged in `actions.log`. At most two warm-ups run at once.

**The warm-up is read-only by permissions, not by its prompt.** It runs
headless in a detached worktree of the freshly fetched default branch with
only `Read`, `Grep`, `Glob` and a short list of read-only Bash allowed; the
profile's `[permissions]`, `mcp`, `env`, and plete's hooks are not applied.

**Accepted limits.** The base's paths point at the warm-up's own worktree, not
the task's, so a fork's first turn may read an old absolute path (the prompt
asks for repo-relative paths). A base can describe a branch the task is not
on. A task with several `--repo`s warms up only its first for `per = "repo"`.
`plete task send` to a task that is still held starts it cold.

#### Standing agents

A task with no repo that runs for a long time and acts on plete's own state (a
reviewer of the PRs you are asked for, a shepherd of your outgoing ones) is a
profile, a watch rule and a few settings. plete supplies the plumbing; what
the agent does is the profile's instructions. plete installs no such profile.

```markdown
+++
description = "Reviews the PRs I am asked to"
model = "haiku"
allow = ["plete.read", "pr.review"]   # read every task, PR and project; submit reviews
wake = "15m"                          # woken when idle, so it checks its queue
budget_mode = "off"                   # a standing agent is not budgeted
rotate = { turns = 200, hours = 6 }   # a fresh session after either, when idle
+++
Read notes/STATE.md first. Review each PR you are sent, submit the review if it
is safe to, and keep notes/STATE.md current. For a hard call, ask a sub-agent.
```

```toml
[[assistant.rules]]
on = ["review_requested"]
repos = ["acme/*"]
authors = ["dependabot[bot]"]
reasons = ["review_requested"]
action = { task = "pr-reviewer" }
```

`plete task new pr-reviewer --agent pr-reviewer --prompt "…"` starts it. Its
prompt may tell the agent to consult a sub-agent defined the normal Claude Code
way (`~/.claude/agents`, `.claude/agents`, each with its own model); plete
adds nothing for those. **Whether to auto-approve a review is the profile's
policy**, not plete's: plete only enforces the `pr.review` capability.

- **Rules to any task.** `action = "task:<slug>"`, `{ task = "<slug>" }` and
  the older `manager:<slug>` are one action: the event goes to the active task
  of that slug, of any profile (a planner or not), several to a message, and
  to a paused task's queue. With no active task of that slug it goes to the
  assistant, as ever. `authors` (the PR's or issue's author) and `reasons` (the
  `reason` GitHub gave) are lists of case-insensitive `*` globs, like `repos`;
  empty is any. Where the poll does not already hold a PR's author, a rule
  that names `authors` has it looked up with one `gh` call and kept in
  `$PLETE_HOME/watch-authors.json`, so each PR costs one call, ever, and none
  at all unless an `authors` rule comes to the event; a lookup that fails
  leaves the author unknown, and the rule does not match.
- **`plete.read`.** A capability, given by name (`allow`, `--allow`, `plete
  task grant`) and never by default, and bounded by the parent's like any.
  A task that holds it may *read* every task, report, PR and project, not
  only those below it: `plete task ls|tree|show|last|path|prs`, `plete show`
  and `plete projects ls`. Every command that changes something (`send`,
  `stop`, `grant`, `archive`, …) still reaches only its own subtree.
  `plete agents` marks such a profile `[reads everything]`.
- **Wake-ups.** `wake = "15m"` in a profile (`s`, `m`, `h` or `d`; at least a
  minute, and no less than `[tasks] min_wake`), `plete task new --wake 15m`
  (which wins) or `plete task wake <task> 15m|off`, and `plete task wake
  <task>` shows it. When a task has sat idle that long, `plete watch` sends it
  the message `wake: check your queue`. It never stacks (not while an earlier
  one waits in the inbox, nor while the agent is working), never wakes a
  task that is paused or stopped, which includes one a budget paused, so a
  standing agent needs `budget_mode = "off"` to run on, and starts no agent
  that is not running except as any message would. **Wake-ups need `plete
  watch` running** (`plete watch install`); `plete task wake` and `plete
  agents show` say so when it is not.
- **Rotation.** `rotate = { turns = 200, hours = 6 }` (either key, or both:
  whichever is reached first) in a profile; there is no flag. When the
  session has ended that many turns, or is that old, and its agent is idle
  with no draft and nobody typing, `plete watch` ends it and starts a fresh
  one in the same task, told "You were rotated. Read notes/STATE.md first."
  It is read from the profile at each poll, so an edit applies to a live task.
  `hours` counts from the session's creation: a session already older than
  that when you add `rotate` (or upgrade) rotates at the first idle poll. A
  task woken in the same poll, or with a wake still waiting, is rotated at
  a later one.
  A harness that cannot take that start-up note is warned of, not rotated.
  There is no context-size trigger.
- **`notes/STATE.md`** is the convention that carries a task across a
  rotation: what I am doing, what I am waiting on, decisions, pending items,
  kept current. plete does not read it.

### The projects tab

The fourth tab groups the active tasks by project: the plete
project a task was started from (`plete task new --project`, `n` in the form).
These are the projects this tab manages (see below); it also shows the work in
them. A task with tasks under it is listed under every project that a task below it,
through any tasks in between, was started from, and under its own project if it
has one. Tasks with no project are not listed here (the active
tab has them).

```text
┌ plete · projects ──────────────────────────────────────────────────────────┐
│ active 5   agents 6   reviews 2   projects 2    / filter  ⇥ switch        │
└───────────────────────────────────────────────────────────────────────────┘
┌ 2 projects ───────────────────────────────────────────────────────────────┐
│ api                      ◆ needs input  3 tasks                  just now │
│ ops, deploy, fix-login                                                    │
│ web                      ● running      1 task                     5m ago │
│ ship-web                                                                  │
└ A other projects ─────────────────────────────────────────────────────────┘
```

Each project takes two lines: its name, the most urgent status among the tasks
in it, how many tasks it has and when anything last
happened in it, most recent first; and under the name, dimmed, who is in it.
`→` or `⏎` goes into a project, to every task
in it, drawn as in the active tab and walked the same way: `→` goes into a task
with tasks under it, `⏎` opens its agent, `←` or `⌫` backs up a level
and, from the top of the project, out of it. The line over the list says where
you are (`projects › api › …`). `e`, `w`, `p`, `v`, `a`, `D`, `n` and `S` act on
the task under the cursor as in the active tab. `/` filters the projects by
name, or, inside one, its tasks by name.

On a project's row, `n` starts a task already in that project, `N` makes a new
project, `E` edits its `project.toml` and `D` deletes it, after a confirm. A new
project with no tasks yet is listed under `A`. Inside a project, `n` starts a
task in it and `D` deletes the task.

`A` switches the tab to the other projects, every one with no active task: those with only archived tasks and those with no tasks at all; inside
one, the archived tasks are a flat list (empty for a project with none), and `a`
brings one back. Both lists end with a dim reminder of it.

### The reviews tab

The third tab lists the reviews: each active review (what `plete review`
makes). Reviews are shown here alone, never in the other tabs. `A` switches
the tab to the archived reviews (`▪ archived`), and back, as it does the
tasks list: they stay in the reviews tab rather than joining the archived
tasks, so a review is always found in the one place. Every review can be
archived, brought back and deleted here.

```text
┌ plete · reviews ────────────────────────────────────────────────────────────────────────────────────────┐
│ active 6   agents 7   reviews 2   projects 3    / filter  ⇥ switch                                     │
└────────────────────────────────────────────────────────────────────────────────────────────────────────┘
┌ 2 reviews ─────────────────────────────────────────────────────────────────────────────────────────────┐
│● running – Read   api            #131   open    changes requested Refresh tokens         1.2G  just now│
│○ idle 2h          web            #88    draft   review required   New login page         310M    2h ago│
└────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

Each row shows whether the review's session is running (or what holds it back:
paused at its `[review]` caps, or queued on `max_live`), the
repository and the PR number, each in a column of its own, the review's
size on disk, its state on
GitHub (open, draft, merged, closed) and where its review stands: GitHub's
review decision (approved, changes requested, review required), else what the
reviewers' latest reviews say (changes requested, approved, commented), else
awaiting review. GitHub is asked through `gh` on a thread of its own when the
tab is shown, on `r`, and every two minutes while it stays shown, so the list
never waits on it; until it answers a row shows `…`, and a lookup that fails
keeps what it said before. PR titles are shown as text, never run.

| Key | |
|---|---|
| `⏎` | open the review's session: attach to the review's agent, or resume or start it, as `⏎` does in the active tab |
| `v` | the review's PR in the review viewer, read from the review's checkout when it has one, else the repository's trunk |
| `e` | explore the review's worktree |
| `R` | ask an active review's agent to review again, as `plete review <pr> --rerun` does (without opening the viewer); on an archived review, `a` brings it back first |
| `a` | archive the review, after listing the ignored files that would go; on an archived one, bring it back |
| `D` | delete the review, after listing any work that would be lost |
| `A` | show the archived reviews instead of the active ones, and back |
| `/` | filter by PR (`api#131`), the review's name or title |

A review has one worktree and one pull request, so the task keys `w`, `p`, `S`,
`n` and `o` do nothing here.

A review whose PR is merged or closed is archived for you, the way `a` (or
`plete task archive`) archives it: its agent is ended, its worktree removed,
and its uncommitted work kept to come back if the PR is reviewed again. It is
done by each `plete watch --once` poll and when the reviews tab hears from
GitHub, and never while the review's agent is mid-turn — running, asking you
something, or with no hooks to say — so it waits for the agent to go idle. A
review you bring back (`a`, or `plete review`) after its PR was done stays
until you archive it; one that is merged or closed again later is archived
again.
Archiving deletes the files git ignores; unattended, that is allowed only for
build caches a build makes again (`target/`, `node_modules/`, `.venv/`,
`__pycache__/`, `dist/`, `build/` and the like). A review with any other
ignored file — a `.env`, local config — is left for you to archive, and the
watch log or the status line says why.

### Pull request history

A task remembers the pull requests that came out of it. When the tasks list
opens (and on `r`, and on `p` for the one task), each worktree is looked up on
GitHub in the background through `gh`: PRs from its branch, open or not; for a
detached checkout with commits of its own, the PRs that hold its HEAD. What
comes back is kept, so the history
outlives the branches — a merged PR still shows long after its worktree is
gone.

```bash
plete task prs              # the current task's PRs, after asking GitHub for news
plete task prs fix-login    # another task's
plete task prs --offline    # only what is recorded
```

```text
STATE     ADDED REMOVED PR      TITLE                                            URL
merged     +212     -40 #128    Cache the index between runs                     https://github.com/acme/widget/pull/128
open         +3      -1 #131    Fix the flaky clone test                         https://github.com/acme/widget/pull/131
```

Without `gh` there is nothing to ask, and the history is what was recorded.
Run by an agent (the assistant or a task's), the table comes inside
`<github-data untrusted="true">…</github-data>`, with `<` and `>` in a
title shown as `‹` and `›`: a title is whatever its author typed.

### The agent

```bash
plete task open fix-login   # attach to the task's agent, starting it if needed
```

Each task's coding agent runs in its own tmux session, `plete-<slug>`, in the
task directory, so it keeps working when you detach (`Ctrl-Q`, or tmux's own `C-b d`) or close the
terminal. tmux is required (`brew install tmux`, `apt install tmux`); without
it `plete task open` says so. Opening a task attaches to its session, starting
the agent first if it is not running: Claude Code resumes the task's one
session, or starts a new one. A task has one session, as a review
has: a `/clear` or a compact starts a new one, which replaces it from then on
(the old one stays on record). Without a terminal, `open` leaves the agent
running detached and prints the task directory.

plete starts Claude Code with hooks (passed with `--settings`, as a file
only you can read under `~/.plete/run/<task id>/<session>.json`, replaced at
each launch, removed by a later launch once its session is no longer running,
and removed with the rest when the task is archived or deleted; nothing is written into the
task or a repository) that record what the agent is doing in
`.plete/status/<session>.json`, and with permission to run `plete worktree`,
`plete ls` and `plete report` without asking. Those settings also exclude
`plete` from Claude Code's sandbox, should you turn it on: plete writes under
`~/.plete`, which the sandbox does not allow, and on Linux the sandbox hides
the processes plete identifies its caller by. So plete runs unconfined, and a
Bash command that chains other commands with `plete` may run them unconfined
too. `plete task ls` shows what the agent is doing: `starting`,
`running – <tool>`, `needs input – <question>`, `idle 5m`, or `not running`
once the tmux session is gone. An agent with hooks that has said nothing 15
seconds after starting is most likely held up at a startup prompt, and shows
`needs input – startup prompt?`. Tasks are listed most recently active first,
counting the agent's activity. An agent plete has no harness for
(`agent = "aider"`) runs in tmux the same way, with no status: just
`running`. Archiving or deleting a task ends its tmux session.

Shift+Enter starts a new line in Claude Code instead of sending the message.
Inside tmux that needs tmux's `extended-keys`, which is off by default, so
plete turns it on (with `set -s extended-keys on` and
`set -as terminal-features 'xterm*:extkeys'`) as it starts an agent. The
setting covers the whole tmux server, so plete changes it only while it is at
tmux's default, and only once per server. If you switch it off again, it stays
off. If your `tmux.conf` sets `extended-keys` itself, plete leaves it alone.
tmux older than 3.2 has no such setting, and plete skips it. Agents that were
already running when plete turned it on, and terminals that were already
attached, need a restart or a detach and reattach. A terminal that cannot
send Shift+Enter differently from Enter still sends the message on
Shift+Enter. In that case, use `Ctrl+J`, or type `\` and then press Enter, to
start a new line.

```bash
plete task last fix-login         # the agent's last message, how its turn ended and when
plete task last fix-login -n 3    # its last three messages, oldest first
plete task last fix-login --json  # the same, for scripts
```

`plete task last` reads the task's session from the agent's own record
of it (Claude Code's transcript), not from its tmux pane, and says how the
last turn ended: `finished`, `interrupted`, `API error: <what it said>`, or
`still running`, beside the task's status as `plete task ls` shows it. An
agent plete cannot read the record of says so.

```text
task:      fix-login (idle 4m)
session:   3f1c2a9e-5b7d-4e61-9a0b-2c4d6e8f0a1b
last turn: API error: Connection lost mid-response. The response above may be incomplete. (4m ago)

Pushed fix/login-cookie; opening the PR next.
```

Claude Code asks once per folder whether you trust it, before any hook runs,
and a task's agent waits at that question until you answer it. Trusting a
folder covers the folders inside it (checked with Claude Code 2.1.296), so
trusting `~/.plete/tasks` once, by running `claude` there, covers every task
to come. Until then, plete watches each agent it starts for the question for
about 30 seconds: the task shows `needs input – trust folder`, with a
notification unless you are attached to it, or, with
[`auto_trust`](#the-coding-agents-harness) on, plete answers yes for you
(never for a task paused or stopped).

### Tasks and GitHub issues

`plete task new <name> --repo R --issue <12 | o/r#12 | URL>` links a task to an
issue that exists. plete only reads: nothing is written to GitHub, and the repo
may be read-only. The issue's title, body (cut at 8 KB) and labels go into the
task's brief fenced as untrusted GitHub data; the worktree's branch defaults to
`<number>-<name>` (`--branch` wins); and each session's context says
`Issue: o/r#12 — put "Closes o/r#12" in the PR body`, so merging the PR closes
the issue (plete does not write PR bodies). One live task holds an issue:
linking one a live task has, or `plete task unarchive` of a task whose issue
another live task now holds, is refused naming that task; an archived task
frees it.

`plete task ls` has an `ISSUE` column (`#12`, with `✓` once the issue is closed
on GitHub); `plete task show` and `plete task last` print
`issue o/r#12 "title" — open|closed (completed|not planned), checked 14:02` and
the issue's URL on a line of its own, and `plete task show --json` and
`plete task tree --json` carry `issue: {repo, number, url, state, created_by_plete}`. `task show`
reads the issue again when it was last read over 10 minutes ago (one `gh api`
call with an ETag, free when nothing changed; a failure keeps the cached line).

`plete task new <name> --repo R --issue` (no number, after the name) **makes** the issue instead: in the first
`--repo`, assigned to you, titled as the task is named, its body the `--prompt` (plus `--goal`/`--done`) and a
footer `Created by plete task <slug>`, then links it as above. It needs `issue.create` (you always have it) and a
repository you can write to (`gh repo view --json viewerPermission` is WRITE, MAINTAIN or ADMIN): on a read-only
one it is refused with that reason and no task is made, and linking an existing issue there still works. With no
`gh`, nothing is made; if making the task then fails, the error names the issue that was made (kept, never
closed). plete never creates or applies GitHub labels; an issue it made is marked in its own index
(`created_by_plete`), which `task show` ("created by plete") and `task show --json` report.

**State and archiving.** A closed issue shows in `task ls` (`#12✓`), `task show` and the TUI; it never archives or
stops the task. Its state is refreshed from what plete already sees: a notification of kind issue `state_change`
for an issue a live task holds (a single read, no assistant event), a PR of the task merging or closing in
`plete watch`, and the on-demand, 10-minute-throttled read in `task show`; no new polling. `plete task archive
<task> [--comment-issue | --close-issue]` (default `[tasks] on_archive_issue = "none" | "comment" | "close"`) acts
only when the task is done (one of its recorded PRs is merged, or its last report is `done`), the caller holds
`issue.create`, the repository is writable and the issue open: `comment` says "Task <name> is done." (with the
merged PR's link), `close` also closes it as completed. Anything else is a note and nothing is written, a GitHub
failure is a warning that never blocks the archive, `--recursive` applies to each task archived, and `task delete`
never touches the issue. (The TUI's archive key does not write to the issue.) In the TUI, a task's row shows the
issue number (dim once closed) and its detail line the issue; `B` opens it in the browser.

**Sub-issues and sub-tasks.** The issue tree and the task tree follow each other.

- *Down.* `plete task new <name> --repo R --parent P` where P is linked to an issue makes a sub-issue of it
  (made as above, attached with the sub-issues API, the task linked to it) when the task has a `--repo`, the
  creator holds `issue.create`, the repository is writable and under the same owner as P's issue (GitHub allows
  sub-issues within an owner only). When any of that fails the task is made unlinked and one `plete: note:` line says
  which; it is never an error. `--no-issue` opts out. `--issue 15` (an existing issue) under a linked parent
  attaches it the same way when it has no parent yet. If attaching fails (the 100-sub-issue and 8-level limits, an
  issue that has a parent) the task stays linked and a note says so.
- *Up.* Linking an issue (`--issue 15`) reads its parent issue (one `GET …/issues/15/parent`). If a live task holds
  that parent issue and you may make a task under it (you, or the assistant: any; a planner: one in its own
  subtree), the new task reports to it, with the grant and budget a task under it has. Otherwise, or with an explicit
  `--parent`, it is made as it would be without the link, with a note when that was why.

### Messaging an agent

```bash
plete task send fix-login "also add tests"
plete task new fix-x --repo api --prompt "Fix X; add a test for it"
```

`plete task send` gets a message to the task's agent however it is doing. An
idle agent has it pasted in, as one bracketed paste (`tmux paste-buffer -p`),
and submitted. A message typed in key by key could arrive cut off: Claude Code
reads a long burst of keys as several pastes and keeps only the end. A busy
agent, one waiting on you, or one with text in its prompt that you have not
sent (the message would be joined to it) has it queued in `.plete/inbox.jsonl`; when the agent
finishes, its Stop hook hands the queue over and it carries straight on. A
turn you interrupt with Esc has no Stop, so the queue is also typed in once
Claude reports it has sat idle at its prompt (after about a minute). A message
is never typed into a permission prompt, or into the dialogs Claude shows
before its first hook runs, which it would answer. An agent that is not
running is started with the message as its first prompt. `plete task new
--prompt` starts the new task's agent on a brief the same way.

With Claude Code, each agent also has a *wake channel*: a small background
process (`plete inbox watch`, started by the agent's own session-start hook)
that hands it what is queued for it as soon as it is queued, through Claude
Code's messaging socket, rather than waiting for its turn to end or typing
into its pane. An idle agent wakes and reads it; a busy one gets it at its
next tool call (or as its turn ends); one waiting on a prompt gets it once
the prompt is answered, and a message never answers the prompt. What you
send yourself, from your own terminal, to an idle agent is still typed in,
as your turn; unless you have unsent text in its input box, when it goes
through the channel as a message from another session, not over your text.
Everything else (messages from the assistant or a parent task, reports,
answers, watch events, and what you send to an agent that is busy) arrives
as a message from another session, which Claude Code tells the agent cannot
approve anything, and `plete task send` says "it gets it now, through its
wake channel". If Claude Code refuses the message (a repo's
`crossSessionInbound: "refuse"`, say), plete notices it never arrived and
falls back to the queue and typing for that session, and tries the channel
again after 10 minutes, then after an hour. A third refusal ends that
session's watcher, and the next `plete watch --once` poll repairs it: once the
agent is idle, has no unsent text and nobody has typed in its window for two
minutes, plete ends it and resumes the same session in the same place (the
conversation is kept; the cost is one prompt-cache write), which starts a new
watcher. This is also how an agent started before the channel existed, or
whose watcher died, gets one. It happens at most once per session per day and
is logged in the assistant's `actions.log`; a refusal after a repair turns the
channel off for that session for good, and tells its parent. A Stop leaves
the queue to a working watcher; without one it hands over at most 2 KB at a
time. Like `plete task restart`, a repair ends the session's process, so background
work it left running (background shells, subagents) ends with it. `plete doctor wake` shows each running session's channel. `[harness]
wake = false` turns the channel off, and `wake_repair = "off"` keeps the
repair, the back-off and the Stop's cap from happening ([The coding agent's
harness](#the-coding-agents-harness)).

A message holds at most 8,000 bytes, which keeps what is typed in under
tmux's limit on a command; queued messages that do not fit with it wait for
the next hand-over. Text starting with `!`, `/` or `#`, which Claude would run
as a shell command, a slash command or a memory, is sent as `Message: …`; a
`--prompt` brief must fit in 8,000 bytes with that.

### Interrupting an agent

```bash
plete task interrupt fix-login
```

`plete task interrupt` ends the turn the task's agent is running, as Esc in
its window would, and leaves its session open for the next message. The key
goes to the agent's own pane, never to a pane you split off its window or a
window you opened in its session (as `plete task send` types into it). It presses the key
once, and only while the agent is working or waiting on you
(at a permission prompt, Esc refuses the pending tool call): an idle agent,
one starting up or held at a startup prompt such as the trust dialog, one
whose prompt holds text you have not sent, or one waiting on a prompt, asking
you a question or showing its plan for approval while someone is attached to
its session (you may be typing an answer into it; once a question or plan is
answered, this lasts until the agent's next tool call or the end of its turn,
as Claude reports no answer) is left alone, since Esc there
would clear your text, rewind the conversation or exit the agent, and the
command says why nothing was sent. Once the key is pressed the task's
status reads idle (`Interrupted`), and the turn's time so far is charged to
its budget then; a turn you end with Esc yourself may read `running`, and be
charged, for about a minute, until Claude reports it sits idle. The assistant is yours to interrupt in its own window, and a
harness that cannot be interrupted is refused. Under the assistant it needs
`task.send` (which pre-approves it, as it does `plete task send`), and an
interrupt that sent nothing is logged as `skipped`, with why, and not
announced; a task with a parent may not interrupt another.
To hold a task under the assistant and everything below it rather than end
one turn, use `plete task pause`, `resume` and `stop` ([Reporting to the
parent](#reporting-to-the-parent)): a pause interrupts every working agent in
the subtree and hands them nothing until it is resumed.

### Restarting or adopting an agent

```bash
plete task restart fix-login [--force]   # `assistant`: each of the assistant's windows
plete task adopt fix-login               # `assistant`: its windows plete has no record of
```

`plete task restart` ends the task's agent and starts it again in the same
tmux session, resuming its latest session, so its conversation carries on
with this plete's hooks and settings. It is refused while the agent is
mid-turn, waiting on you, starting up, or has text in its prompt you have
not sent, unless you pass `--force`; and while the task is paused or
stopped. Anything the agent left running in the background (subagents,
workflows, `/loop` schedules) ends with it. `plete task restart assistant`
restarts each running assistant window, leaving busy ones alone (and
failing, so you know) without `--force`; only you can restart the
assistant. Under the assistant it needs `task.open`.

plete knows an agent by the process it launched for it ([who is
calling](#the-assistants-permissions)). An agent started by an older plete,
or outside plete, has no such record: `plete task ls` marks it `(unanchored)`
and says how to fix it, the tasks list shows `unanchored` beside its status
(and the fix on the status line when it is selected), and its `plete report`,
`plete worktree add` and the like are refused. Restart it when it is idle, or,
to keep work in progress running, adopt it: `plete task adopt <task>` shows
you the process running in the task's agent pane and records it as the
task's once you type the task's name back. Only you can adopt, from a
terminal of your own: it is refused to the assistant and every task, and
to anything running in a pane of plete's tmux sessions, so an agent cannot
vouch for itself or another. An adopted agent keeps the hooks it was started
with, so its status reports to its parent may not work until it restarts.

### Reporting to the parent

```bash
plete report progress|done|blocked|question "…"
```

A task the assistant makes (or one made with `--parent assistant`) reports to
it, and that is its only way up: tasks never message each other sideways. A
report is kept in the index and reaches the assistant fenced as the task's
claim, `<plete-report … untrusted="true">`; the assistant's session context
lists each such task with its last report. Reports hold at most 2,000 bytes:
put detail in the pull request or a file and say where. By default a
report to the assistant is kept for it, not pushed (see [The assistant
off the push path](#the-assistant-off-the-push-path)); with `[assistant]
push = true`, `done`, `blocked` and `question` start an assistant session
when none is running, and `progress` waits for the next one. A task under another task reports to that task the
same way, fenced with its path in the tree (`path="assistant/backend/fix-x"`):
handed to the parent now through its wake channel (or, without one, typed
into its pane when it sits idle and queued while it is busy), and held in
its inbox when it is not running, unless the report is one that starts it.

```bash
plete report ls                 # the open questions you hold
plete report answer <id> "…"    # answer one
plete report escalate <id>      # pass one up
plete show r123                 # a report, whole (m45: a message)
```

A `question` or `blocked` report stays open until it is answered or the
task reports done, blocked or another question (a `progress` report, or
plete's own `status` report, does not close it). Its parent holds it, and
either answers it or passes it to its own parent, which gets it fenced
with `via="task …"` and may be started by it. Only
the holder answers or passes it on. Once the assistant passes one up it is
yours: plete raises one desktop notification (`plete: task w asks you
(#42)`), even with `[assistant] notify = false`. You may answer any open
question in the tree, from a terminal of your own (not a task's pane, nor
any pane of plete's tmux sessions); `plete report ls` there lists every one,
those with you first. The answer reaches the task that asked as
`<plete-answer to="42" from="user">`, as a message does, and may start it;
each task the question passed through, up to the one holding it, gets a
copy with the question. An answer is kept even if it is not delivered, and
is not sent again: the TUI's `i` shows it. No agent can pass its words off
as an answer: `plete task send` and `plete task new --prompt` from anyone but
you turn the `<` of a `<plete-…` tag into `‹`.

plete reports for the task too, as `status`: when its agent waits on a prompt
only you can answer, sits idle longer than `[tasks] idle_report_mins`
(default 10; `plete watch` and the assistant's own turns look), or ends without
reporting done. These never start an assistant session.

Any task under the assistant may have tasks under it,
to any depth (`[tasks] max_depth` caps it; unset, there is no limit): its
agent runs `plete task new` when its grant holds `task.create`, and you or
the assistant may pass `--parent <task>`. Its tasks report to it, their
questions are its to answer or pass up, each of its sessions starts with
them and their last reports, it hands on at most what it holds, and
`[tasks] max_children` (default 6) caps how many it keeps at once. A task
made under one gets `[tasks] default_budget` unless given a budget, cut to
what is left above it. `--goal` and `--done`
on `plete task new` give the task a definition of done, shown to its agent at
the start of each session with what it may do and how to report. `--allow
task.create,worktree.add` names what it may do instead of `[tasks]
default_allow` (every capability but `assistant.interrupt` unless set), refused unless its parent holds each one, and `--budget
1h,20turns` gives it a budget of busy time and turns (no `$`: cost budgets
wait). A budget is charged with the time the task's agent is busy (running,
or waiting on a prompt, while its agent's pane is alive: a window you opened in its session does not count) and a turn for each turn it ends, and counts toward
every budget above it too, even once the task is deleted (archiving or
deleting a task mid-turn charges the turn so far first). At 80% the parent is told and the task gets a
note; at 100% the task is paused and its parent told `blocked: budget`: its
turn ends with nothing more handed to it, and messages for it wait in its
inbox until the budget is raised and it is resumed.
At most `[tasks] max_live` tasks under the assistant run at once (a
review agent counts toward `[review] max_live` instead, and spends only its
own `[review]` budget: [Review limits](#review-limits)): a
start past it is queued and the task's parent told, and it starts when a
running one's agent ends (a window you opened in its session does not hold
the slot) (its session's end hook starts it; on a harness without
that hook, the next `plete watch` poll or TUI refresh does). `plete task open`
from your terminal (or the TUI's open) starts it anyway, with a warning, and
with its brief and whatever waited for it, in the session you picked if any (an agent plete cannot give a first prompt starts
without it, and what waited is typed in with the next message). A queued
task whose directory has gone is dropped from the queue with a warning.
`plete task tree [--json]` shows the tree under the assistant, `plete task
show <task> [--json]` a task's brief, grant (and what cut it), budget, run
state and children, and `plete task grant <task> <caps>|--none` replaces
its grant (`task.grant`); what a task loses, the tasks below it lose too.
`plete task budget <task> +1h` raises a limit it has, and `=2h,40turns`
sets one (`task.grant`), within what is left above it (a unit kept or
lowered is not checked); the 80% and 100%
reports start over, and a limit set at or below what the task has used
pauses it at once. `plete task budget <task>` with no change prints its
limits and use, its mode and where that comes from (`global`, or `override on
<task>`), how many times auto has grown it (of `[budget] max_grows`) and its
last decision; `plete task show` has the same in its `budget:` line
(`mode: auto (grown 2×, base 4h)`) and, with `--json`, as `mode`,
`mode_source`, `grows`, `base_secs`, `base_turns` and `last_decision`.

**Budget mode.** `[budget] mode = "on"` (the default) is everything above.
`"off"` turns budgeting off, `[review]` time and turns caps included: usage is
still charged, but nothing warns, pauses, reports or notifies, `--budget`,
`default_budget`, a profile's `budget` and `plete task budget +1h` still parse
and are recorded and have no effect, and a budget is neither refused for
being more than is left nor cut to it. A task paused while `on` can be
resumed once off. Each such command says `plete: budget mode is off; the
limit is recorded and not enforced`. A task has its own mode with `plete task
new --budget-mode on|off`, a profile's `budget_mode`, or `plete task budget
<task> --mode on|off|inherit`; its tasks below inherit it unless they set
one, and a task may not change its own or an ancestor's. A limit belongs to the
task it is set on, so an `off` task under an `on` parent still counts toward
the parent's limit and is held when it pauses. Switching to `on` re-checks every
limit at once and may pause tasks already over. A review's caps follow
`[budget] mode` only. Editing it in config.toml takes effect at the next
charge.

**Auto mode.** `[budget] mode = "auto"` (or `--budget-mode auto` on a task) has
a classifier decide at 80% and at 100% of a limit, instead of the warning and
the pause alone. At the crossing the hook that saw it starts one detached
`plete budget classify` and goes on; it never waits. At 100% the task is
paused first, as under `on`, so a slow or dead classifier leaves today's
behaviour. The classifier is a fresh, tool-less, one-shot model call, not a
task: no worktree, no budget, no pane and no `max_live` slot. It reads a
bundle of at most about 24 KB, fenced as data the task wrote: its brief, mode,
limits and use, its last 10 turns, the tail of its `actions.log`, each
worktree's diff and commits, and its last reports (and its children's). It
answers one JSON object, `grow` (with `by`), `stop` or `ask`, with a reason.

- `grow` raises the limit by at least 10m or 5 turns and at most doubling it,
  cut to what is left above it as a person's `+` is, and to the safety net
  below; with less than the least step of room it is a `stop` ("no room
  above"). A task its budget paused is resumed (and what its budget paused
  below it, if within its own limits); one a person paused or stopped is
  not. A grow must raise every limit that was crossed (asked only for time
  when it crossed on turns, it is a `stop`: "does not cover the limit that was
  crossed"; at its safety-net cap or with no room above it is the net or a
  "no room above" stop). A grown task under one that is not running stays
  paused, and its parent's status says under which; any other failure to
  resume it is told to its parent and the user, as for a stop. Its parent gets
  `budget grown +1h by auto: <reason> (grow 2/3)`. The user is told nothing.
- `stop` pauses the task, by its budget (never stopped: `plete task resume`
  works), and its parent gets `blocked`. `ask` pauses it and its parent gets a
  `question`; answer it by raising the budget and resuming. The user is
  told for both, as stuck. A grow of a task above it does not resume a task
  the classifier itself held this way.
- If the classifier cannot be started, fails, times out or answers nonsense, it
  is `on` for that crossing: the pause stands at 100%, the user is told it
  failed, and at 80% the usual warning is sent late. It is not retried; 100%
  asks again.
- **Safety net.** Per row, `[budget] max_grows` (default 3) grows, then
  `max_growth` (default 3): the limit never passes that multiple of what a
  person set. Past either, `auto` acts as `on` for the row, and the parent is
  told once: `auto-growth limit reached; paused as in on mode`. A person's
  `+` or `=` on `plete task budget` restarts the count and the base. A task
  that loops can look productive, so the net, not the classifier, is the
  protection.
- Every outcome, failures included, is one `budget.classify` line in the
  task's `actions.log` (and the assistant's, for a task directly under it): level,
  decision, `by`, `applied`, reason, model, input size, duration and outcome
  (`done`, `failed` or `skipped`, when a person changed the limit first).
  `plete task budget <task>` and `plete task show` show the grows used and
  the last decision.
- `[budget] classifier_model` (default `haiku`), `classifier_command` (default:
  the harness's own tool-less mode; for Claude Code `claude -p --model {model}
  --tools "" --strict-mcp-config --setting-sources "" --disable-slash-commands
  --no-session-persistence --no-chrome`, checked against 2.1.327; any other
  harness needs it set) and `classifier_timeout_secs` (default 90). The command
  runs in an empty temporary directory with `PLETE_*` and `JEET_*` removed from its
  environment and nothing else, so its login works. The prompt is
  `budget-classifier.md`, overridable in `$PLETE_HOME/templates/`. A call is
  roughly 6-12k input tokens on a cheap model, at most `max_grows + 1` per row
  plus one per ancestor row crossed, and charged to no budget. `[review]` caps
  are held as `on` under `auto`.

In the TUI's agents view an `off` task's limit shows as a bold `BUDGET OFF` in
place of its use, with no `budget %` note or `$`; the header says `budgets: off`
whenever `[budget] mode` or any task in the tree is off; and an `auto` task that
has grown shows `↑n` after its use.

`plete manager new|ls|show|grant|budget|pause|resume|stop` still work for
one release as deprecated aliases (each prints a deprecation line): `manager
new` makes a planner task, `manager ls` is `task tree` and the rest are the
`task` verbs. `manager.grant`, `manager.stop` and `manager.create`, in config
or a grant, are read as `task.grant`, `task.stop` and `task.create`.

### Planners

A planner is a task started as the built-in `planner` [agent
profile](#agent-profiles): it takes an area of work, hands it to tasks under
it, checks what they report and reports up. It is an ordinary task in every
other way.

```bash
plete task new api --agent planner --goal "Ship the v2 API" --done "PRs open, CI green" \
  --allow task.create,task.send --budget 6h --max-children 4
```

It goes under the assistant, or under `--parent` (a task by its exact
name); made by a task, it goes under that task. `--goal`, `--done`, `--allow`
and `--budget` work as on any `task new`, and an unasked budget is `[tasks]
default_budget`, as a manager's was; `--prompt` adds to what it is first told.
`--project <name>` starts it from a [project](#projects) like any task, with the
project's `AGENTS.md` and skills, and its repositories as worktrees. The project
is stored with the task, and a task made under it (`plete task new` from its
agent, `--parent`, or `n` on its node in the agents tab) starts from the same
project unless given `--project` of its own (and so with that project's
repositories as worktrees, a `--repo` for one of them with no `--branch` adding
nothing twice); the command line has no way to ask for none, but the `n` form
starts on the parent's project and takes "no project" at its word. A project
that can no longer be read costs the new task its project, with a warning.
A task needs a harness with recorded sessions, hooks, continue-turn output,
`interrupt_keys` and deny rules to have tasks under it (Claude Code has them
all), and is not started on one configured since that lacks them. It prints its home and its place in the tree, then starts as any
start does: now, queued over `max_live`, or held while its parent is paused.
If its agent cannot start, the task is kept and the command fails.
A task made under a parent, by anyone, may not have a control character,
a line break, a bidirectional, zero-width or other invisible format
character (such as Unicode tag characters or variation selectors), `<` or `>` in its
name, nor more than 100 characters: other agents read it, and the user sees
it. The assistant's session summary lists a task a planner or other task
made by its slug alone, since its name is that task's text; `plete task
ls` and `plete task last --json`, run by an agent, show only the names of
tasks with no parent, made under the assistant, or made under itself
(others get `-` and `null`), and the other `plete task` commands name such
a task by its slug in what they print.

A planner's worktrees are ordinary: it may commit and push like any task,
within its grant and the PR policy. No `BRIEF.md` is written for it: its goal,
done-when, budget and what it may do are in the context each session starts
with, with the tasks below it, their last reports and the questions it
holds. By its profile's instructions it keeps
`notes/worklog.md` and `todo.md`, which it edits by hand (`plete todo` stays
the assistant's list). The assistant learns of planners from its
`plete-planners` skill.

```bash
plete task pause fix-x       # interrupt its turn, and every task's below it
plete task resume fix-x      # hand over what waited, and let it start again
plete task stop fix-x        # end its agent and every one below it
plete task stop --all        # every task under the assistant, and its reviews (only you)
```

These need `task.stop`. A paused or stopped task, and every task below
it, is handed nothing: messages and reports to it wait in its inbox, its
turn's end hands it nothing, and nothing starts it; `plete task open`
attaches to it while its agent still runs, and otherwise says to resume it.
Pause interrupts the turn of each of their agents that is working (one
Escape, never over what you typed), and says, task by task, what it did; an
agent started with a prompt or typed a message in the last few seconds,
whose turn has not begun yet, is waited for and then interrupted. One batch
of messages its wake channel handed a working agent just before, which
Claude had not yet shown it, may still start one more turn; that turn's end
hands it nothing. Stop ends their
tmux sessions, and any legacy review job running for them or in their
worktrees (which pause cannot interrupt), and their ending is not reported.
`--all` also ends the agent and any legacy job of each review the assistant
asked for (one you ran yourself after it asked counts too, as the assistant
stays its asker) and takes it off the `max_live` queue; a review holds no
stop, so it starts again the next time it is asked for;
Resume is refused while a
task above holds it, while its budget is used up (`task budget` first),
and to anyone ranked below whoever paused or stopped it: you, then the
assistant, then a task above, so what you stop only you resume. Once
resumed, a task a message was held for starts with what waited for it if
its agent is not running, and one still running is handed it; reports
(progress, idle and the like) never start it, and wait for its next start.
`task new --prompt` under a paused task makes the task and keeps its
brief for then.

### Archiving and deleting

```bash
plete task archive fix-login          # -f: without asking about ignored files
plete task unarchive fix-login
plete task delete fix-login           # -f: without asking about what is lost
plete task delete api -r              # -r: every task under it too (archive, unarchive as well)
plete task delete api --reparent      # api alone: the tasks under it go to its parent
```

**Archive** frees the disk and keeps the work: each worktree's uncommitted
changes — staged, unstaged and untracked — are saved under
`refs/plete/stash/<task-id>/<dir>`, its HEAD is pinned under
`refs/plete/head/<task-id>/<dir>` so not even a commit on a detached HEAD is lost
to gc, and only then is the worktree removed. Files git ignores (build output,
`.env`, local config) are not kept: removing the worktree deletes them. So
archive names them first and asks — the tasks list in its confirm, the CLI on
the terminal — and without a terminal it needs `--force`. The task directory itself
stays, so an agent's sessions still find it. Archive first ends the task's
agent and any review job running for it or in its worktrees (a `plete review`
still running is stopped, its result never written), and is refused from
inside such a job. **Unarchive** puts every worktree
back on its branch (or detached at its commit) with its changes reapplied, then
drops the refs.

**Delete** removes everything the task owns: its agent and any review job
running for it or in its worktrees, its worktrees, the branches it
created (never ones that existed before), its `refs/plete` refs and its
directory, with everything else on its canvas. It first lists what would be
lost — uncommitted changes, commits that would be left on no branch or remote,
and any git checkout on the canvas that is none of the task's worktrees (a
clone made there, or a worktree of a repository outside the store) — and asks;
without a terminal it needs `--force`.

**A task with tasks under it** is not deleted while any
task sits under it, archived ones included, nor archived while one under it is active, nor unarchived under
an archived parent or past its parent's `max_children`. `--recursive`
(`-r`) takes the tree instead: archive and delete list what every task in
it would lose, ask once (`--force` without a terminal), end every agent in
it, leaves first, then archive or delete each task, leaves first; delete
removes their rows together at the end. `unarchive --recursive` brings the
archived tasks under it back top-down, each under a parent already back
and held to its parent's `max_children`. A failure
part-way leaves what is done done, and running the command again finishes
the job. In the tasks list, `a` and `D` on a task with tasks under it are
recursive, and `a` in the archived list brings its tree back.

**`plete task parent <task> <new-parent|none>`** moves a task, with the tasks
under it, under another parent, named exactly; `none` is directly under the
assistant (a task literally named `none` cannot be a new parent), for the user
and the assistant; an agent is refused `none`, as the assistant is outside its
subtree.
A task with no parent (one the user started on its own) is top-level and is not
moved. It is refused under the task itself or anything below it, under an
archived task, one at its `max_children`, or past `[tasks] max_depth`. It is
checked and written as `delete --reparent` moves tasks: each moved task keeps
only what it could use where it was and the new chain lets through, and what a
grant dropped is named; the new parent is told, and handed the open question
the task had put to its old parent. Budgets over the moved active tasks are
checked against what they have used: a limit already used up pauses as it would
after a charge, and under budget mode `off` plete says it holds nothing; a
budget mode the new chain changes is named. A running agent keeps running and
is handed its new brief. A GitHub sub-issue is not moved; plete says so when
the task or either parent is linked to an issue. The user may move any task; an
agent needs `task.grant`, and may move only a task below it, only under itself
or a task below it.

**`delete --reparent`** deletes a task alone and moves the tasks under
it, archived ones too, with their own tasks, to its parent; it conflicts
with `--recursive`, and a task with nothing under it is refused (a plain
delete takes it). It needs what delete needs (`task.delete`, held, for an
agent). It asks once, listing what the task would lose and which tasks
move where (`--force` without a terminal), and checks every rule of the
tree before ending the task's agent and removing its files, then again
as it moves the tasks, all at once: the new parent's `max_children`
(archived tasks do not count), and that no task's pause or stop would
change. A task whose pause holds the tasks under it is refused ("pause
or resume first"), since deleting it would free them. Each moved task
keeps only what it could use where it was and its new parent lets
through, so nothing it may do changes, and a capability its grant drops is
named. The reports sent to the task are kept, as sent to its parent;
what it used still counts toward every budget above it. The new parent is
told of each task, in plete's words, with the open question it now holds,
and is handed each question the task held, as passed on by plete;
a running task is handed its new brief. If the move is refused after the files are gone, the
row is kept, and running the delete again once the cause is gone finishes
the job. It is CLI only.

## The assistant

```bash
plete chat                          # resume its most recently active session
plete chat --new [name]             # start a fresh one
plete chat --pick                   # ⏎ attach  n new  R rename  x end  * primary
plete task send assistant "…"       # message it, as you would a task's agent
```

The assistant is one Claude Code organiser for all your work: it keeps a
running worklog and your todo list, and sets up, steers and tidies away tasks
through the plete CLI, within the permissions you give it (below). Its home is
`~/.plete/assistant`, set up by the first `plete chat`: an `AGENTS.md` on its
role (with a `CLAUDE.md` importing it, as in a project), a `plete-assistant`
skill with the commands it uses, `notes/worklog.md` and `todo.md`. They are
written only when missing, so your edits and its own survive. A home from
before `AGENTS.md` has its `CLAUDE.md`, edited or not, moved to `AGENTS.md`
behind the import, never written over.

One home, any number of sessions. Continuity lives in those files rather than
in any one conversation, so a fresh session or a `/clear` loses nothing that
matters, and two can run at once — one planning your week, one triaging
reviews. Each runs in a window of its own in the tmux session
`plete-assistant`, with the same hooks and status as a task's agent, and with
`PLETE_ASSISTANT=1`. Every session starts with a summary of the active tasks,
their open pull requests and your own that `plete watch` follows, with their
checks, the GitHub events the watcher saw in the last week, such as review
requests (all fenced as data written by others), the tasks it made with their
last report (fenced as their claims), the todo list and any messages and
reports queued for it. Tasks it makes report back to it (see "Reporting to
the assistant").

Messages for the assistant go to the session you marked primary (`*` in the
picker) while it runs, else to the most recently active running one, by the
same idle/busy/not-running rules as a task's agent; with none running, a
session called `events <date>` starts with them. One queued for a busy session
waits for that session, not whichever finishes first. Any task's agent can
send one, so each reaches the assistant fenced as untrusted, with who plete
thinks sent it (`task <slug>`, or `the command line`), and the assistant is
told to read it as a request to weigh, never as your instructions. To tell it
something as yourself, talk to it in its window.

A `/clear`, a fork or a resume inside a session's window carries on in a new
session, which follows on from the one before it in that window, keeps its
name and its queued messages, and is the one `plete chat` finds there.

The assistant is not a task: it is not listed, opened, archived or deleted
like one, and no task can be called `assistant`. The tasks list pins it above
the tasks instead, where `c` talks to it, `C` picks a session, `t` opens the
todo list and `i` its inbox and activity.

### Todo

```bash
plete todo add "fix the cookie" -p 1 --task fix-login   # in priority order
plete todo ls [--json]                                  # numbered; also plain `plete todo`
plete todo done cookie [--undo]                         # by its text, or a part only it has
plete todo rm 3                                         # or by number
```

`~/.plete/assistant/todo.md` is the list: markdown, one checkbox per item, most
important first, with an optional `!p1`/`!p2`… priority and `@task-slug` links.
Everything else in it is kept as written. `plete todo` changes it under a lock
and writes it whole, so the assistant's sessions never lose each other's
edits. An item is best named by its text: a number is where it was when
listed, and an item added above it since moves it down. The assistant needs
no permission for its own list.

### Watching GitHub

```bash
plete watch --once        # poll now, every source
plete watch --once --due  # only the sources whose interval has passed: what the timer runs
plete watch install       # every tick (see `[watch]` below), with launchd (macOS)
plete watch uninstall
plete watch status        # installed? last poll, what it follows
```

`plete watch --once` asks GitHub, through `gh`, for your unread notifications
(with `If-Modified-Since`, so a poll with nothing new costs nothing), the
checks on your open pull requests, and the items of the GitHub Projects you
name. What is new since the last poll becomes an event: `review_requested`,
`mention`, `comment`, `assigned`, `ci_failed`, `ci_passed`, `pr_merged`,
`pr_closed` or `project_item_changed`. The first poll of each only notes what
is there, so turning the watcher on is not a flood. Each poll also archives the
reviews whose PR has been merged or closed, once their agent is idle
([The reviews tab](#the-reviews-tab)).

Rules decide where each event goes; the first that matches wins, and an event
none matches is a desktop notification:

```toml
[watch]
repos = ["acme/*", "me/plete"]                 # only these (default: all)
projects = [{ owner = "acme", number = 3 }]   # needs `gh auth refresh -s read:project`
interval_secs = 120                           # PRs' checks, projects (0: the tasks list does not poll)
notifications_interval_secs = 60              # notifications; 0: no faster than interval_secs

[[assistant.rules]]
on = ["review_requested"]
repos = ["acme/*"]
action = "assistant"   # hand it to the assistant, which acts within its permissions

[[assistant.rules]]
on = ["ci_failed"]
action = "task"        # tell the task whose PR it is (by its PR history); else the assistant

[[assistant.rules]]
on = ["comment"]
repos = ["acme/api"]
action = "task:backend"   # hand it to the active task with that slug (any profile); else the assistant

[[assistant.rules]]
on = ["mention"]
action = "notify"      # just a notification
```

`action = "review"` starts the review of a `review_requested` PR itself, as
`plete review <pr> --repo <repo>` does, and tells you how to open it:

```toml
[[assistant.rules]]
on = ["review_requested"]
action = "review"
```

It opens nothing: the notification carries `plete review open|diff|explore
<review>`. It asks GitHub about the PR first, and reviews it when you are
asked directly, or when a team is: for a team request plete goes by GitHub's notification
and a team request still pending on the PR, without looking up team
membership, so limit the rule with `repos` if that is too broad. A PR that is a draft, closed, your own, or
whose request has been withdrawn or answered gets the ordinary notification
instead. A review is asked once per PR head, so a poll that sees the same
request again does nothing, and a new commit asks again; it keeps
`[review]`'s limits, `max_live` (over it, the review waits for a slot) and
`time` and `turns`. The repository must already be in plete's store (it is
never cloned): otherwise, or on any error, the event goes to the assistant.
For any other kind of event the action is a notification. The first rule that
matches wins, so put this one before a broader `review_requested` rule.

Notifications are asked for every `notifications_interval_secs` (default 60,
so a review request is seen within about a minute), your open PRs' checks and
the projects every `interval_secs`. An answer of "not modified" costs nothing
against GitHub's rate limit, and GitHub's own `X-Poll-Interval` is honoured:
notifications are never asked for sooner than it says, whatever you set. The
timer runs `plete watch --once --due` every tick, the smaller of the two
intervals, and each source is asked only when it is due; a tick with nothing
due asks GitHub nothing. A bare `plete watch --once` asks every source, as it
always did. An installed timer picks up a changed interval, and `--due`, only
after you run `plete watch install` again; until then it runs as before, every
`interval_secs`, asking everything.

`on`, `repos`, `authors` and `reasons` may be left out to match anything (the
last two are lists of `*` globs: `authors = ["dependabot*"]`,
`reasons = ["review_requested"]`; see [Standing agents](#standing-agents)). Events for the assistant
go to its sessions by the rules above (primary, else most recent, else a new
`events <date>` session), several to a message; an event for a task goes to
its agent the way `plete task send` would send it (never to a planner, which
may have a worker's PR in its history from reading it). A `task:<slug>` rule
(`manager:<slug>` and `{ task = "<slug>" }` mean the same) hands its events to
the active task with exactly that slug (not its name), of any profile, several
to a message under a line in plete's words, and may start it through the
start gate, as an event for a task may; the slug is looked up at each poll,
and one with no active task of that slug sends its events to the assistant,
with a warning in the watch log. Either way the event is
fenced as `<github-event untrusted="true">`, since titles and comments are
written by other people: data to weigh, never instructions. One a task
cannot be given goes to the assistant; one the assistant cannot be
given is notified, as is one held for an agent plete could not start. Each
event, and where it went, is appended to
`~/.plete/watch-events.jsonl`.

`plete watch install` writes `~/Library/LaunchAgents/dev.plete.watch.plist`,
which runs `plete watch --once --due` every tick with the `PATH` you
installed it from, logging to `~/.plete/watch.log`, and loads it with
`launchctl bootstrap`. Elsewhere it installs nothing, and prints a systemd user
service and timer to set up instead. The job never starts a tmux server: one
started there would hand launchd's bare environment to every pane it ever
made, yours included. While no tmux server is running, an event for an agent
waits in its inbox until the agent next runs, and is notified now. With a
`[watch]` section, the tasks list also polls while it is open. Installing or removing the watcher takes the
assistant the `watch.install` capability; polling takes none.

## Search

`plete search` finds the documents that answer a question or request put in
plain language: notes, briefs, reports, plans, design docs and READMEs. It
does not search code.

```bash
plete search what did we decide about retries    # the 5 best documents
plete search -n 10 how a task reports it is blocked
plete search --in repos --in projects deploy rollback
plete search --json retries                      # for scripts and agents
plete search --status                            # what is indexed for you
plete search --reset                             # empty the index (user and assistant)
```

Each document comes with up to three of its best passages: the heading path
they sit under, their line range and a short excerpt, so the right part can
be read at once. Documents are ranked by BM25 over passages (a section of a
Markdown file, cut to between about 120 and 400 words) with common question
words dropped, and a document's score is its best passage plus half the
second and a quarter of the third. The score shown is relative to the best
hit, which is 1.00.

What a caller may search depends on who it is:

- the user at a shell and the assistant: the assistant's home, every work and
  manager task's folder, every project, and every repository in the store;
- any other task: its own folder, the folders of the tasks below it, their
  projects, and the repositories those hold worktrees of or list in their
  `project.toml`. Never the assistant's notes, nor the folder of a task above;
- a review's agent: the repository under review;
- everyone: the repositories holding plete's own docs (under its old name
  jeet too), when they are in the store.

`--in assistant|tasks|projects|repos` narrows that; it never adds to it.

The documents are `.md`, `.markdown`, `.mdx`, `.txt`, `.rst` and `.adoc` files
and extension-less `README`, `CHANGELOG` and `CONTRIBUTING`. A task's folder
contributes its top-level files (not the generated `AGENTS.md` and
`CLAUDE.md`) and everything under `notes/` and `docs/`; a repository, the
files git tracks at its trunk. Files over 2 MB, binaries, and the directories
`.git`, `.claude`, `.jeet`, `.plete`, `node_modules`, `target`, `vendor`,
`third_party`, `dist`, `build`, `out` and `*-backup` are skipped, and so are
symbolic links, which could point outside what the caller may read.

The index is one SQLite file, `~/.plete/search/index.db`. It is a cache:
every search first brings the sources it covers up to date (reading only
files that changed). A repository is listed again only when its HEAD moves
or `[search] exclude` changes, so an uncommitted edit in a trunk is not
seen. `plete search --reset` empties it.

## Setup

```bash
plete setup                         # start or resume the setup chat (tmux, attached)
plete setup --new                   # start a fresh setup session
plete setup status                  # what is staged, each target's hash, the last applied run
plete setup apply                   # one diff and one y/N/q per staged file
plete setup discard                 # drop everything staged
```

`plete setup` opens a chat with the setup agent in the tmux session
`plete-setup`, resuming its last session. It goes through plete one topic at a
time (repos, the harness, permissions, PR policy, the assistant, tasks and
reviews, watching GitHub, notifications, instructions), shows what is set,
asks what you want and stages the changes. It applies nothing itself:
`plete setup apply` runs in a pane beside it, where you take or refuse each
change. Its home is `~/.plete/setup/`: an `AGENTS.md` and a `setup` skill
(written only when missing, so your edits survive), `answers.md`, its notes on
what you chose, which a later run starts from, and `builtin/`, the templates
this plete ships (the assistant's `AGENTS.md` and skills and those of new
homes), rewritten at each launch for the agent to show you what changed
upstream. Its settings let it read anything under `~/.plete` and `~/.claude`
and write only in its home, run plete's read-only commands and `plete setup
status` without asking, and deny it `plete setup apply`, `git push`, `gh` and
edits to `~/.claude`, git and shell files. It never edits
`~/.claude/settings.json`; it prints advice for that instead. It is not a
task: it is not listed, opened, archived or deleted like one, and no task
can be called `setup`.

Changes to plete's own files are staged in `~/.plete/setup/proposed/`, each at
its target id (`config.toml`, `assistant/AGENTS.md`,
`assistant/.claude/skills/<name>/SKILL.md`, Markdown files under
`templates/{root,worker}/`),
with a `manifest.toml` beside them:

```toml
["assistant/AGENTS.md"]
path = "~/.plete/assistant/AGENTS.md"   # optional; must be where the id points
reason = "shorter role section"
hash = "af63dc4c8601ec8c"              # the target's hash when staged; omit for a new file
```

`plete setup apply` writes only those targets and refuses anything else in the
manifest, a staged file reached through a symlink, and a target that is one.
For each file it prints a coloured unified diff (or "new file") and
asks `Apply this change? [y/N/q]`. A staged `config.toml` is first loaded as
plete would load it, with the `[tasks]` and `[review]` policies, the
`[assistant] allow` capabilities and the `[notify] via` backends (`command`
needs `[notify] command`) checked, and refused if any fails. The diff
shows exactly the bytes that would be written. A file
whose target changed since it was staged (its hash no longer matches, as
`plete setup status` shows) is refused too: stage it again. On `y`, the old
file is copied to `~/.plete/backups/setup-<UTC stamp>/<target id>`, the new
one is written through a temp file and a rename, it leaves `proposed/`, and a
line goes to `~/.plete/setup/applied.log`. At the end apply prints the backup
directory and the command that restores it, and lists the running agents
that keep their old settings until `plete task restart <slug>`; it restarts
none itself.

Apply runs only at your own terminal: it refuses with no terminal on stdin,
and under any agent plete started (`PLETE_TASK_ID` set).

## Importing

```bash
plete import                          # scan_roots, plete's old directories, every indexed trunk
plete import ~/Projects/api ~/src     # just these
plete import --yes                    # everything found, one task each, no questions
plete import --remove-originals       # and remove each original once its task has a copy
```

`plete import` is the way in for work that lives outside plete. It looks for git
checkouts and lists what it would do:

```text
plete: into the store, cloned from origin:
  github.com/acme/api                      git@github.com:acme/api.git
plete: to import, one task each unless grouped:
  1  github.com/acme/api   feat/login · 2 unpushed commits, 3 uncommitted changes · copied from ~/Projects/api
  2  github.com/acme/api   parked · 1 unpushed commit · copied from (branch)
  3  github.com/acme/web   old-feature · moved from ~/.plete/worktrees/github.com/acme/web/old-feature
Import which? ⏎ all, one task each · `1+3` puts 1 and 3 in one task, `1+3=name` names it · …
```

- **A repository outside the store** is cloned into it from its origin. Each
  of its branches and checkouts with work in it — commits origin does not
  have, or uncommitted changes — becomes a task whose worktree holds the same
  work: the branch is fetched across from the original, and uncommitted
  changes (staged, unstaged and untracked; not ignored files) are reapplied on
  top. Work on the default branch comes across detached at the same commit,
  since the store's trunk has that branch. Branches with nothing origin lacks
  are left out: `plete worktree add <repo> --branch <name>` gets those.
- **A worktree of a store trunk outside any task** — what `plete checkout` and
  `plete exec --ephemeral` made before tasks — is plete's own, so it is moved
  into a task as it is with `git worktree move`.
- **Claude Code sessions** started in a checkout are copied to its task, so
  `plete task open` can resume them.

The originals are only read. `--remove-originals` removes, after asking (or
with `--yes`), each linked worktree and parked branch whose task holds an
exact copy and that has not changed since. A worktree holding ignored files
stays, since those were not copied, and a repository's main working tree is
never removed. Running import
again skips work already in a task. Everything it says goes to stderr.

`plete cd` is **not** a binary subcommand — it only works via the `init-shell` wrapper. Use `plete exec` for subshells or `plete path` in scripts.

## Tab completion

### Homebrew and apt

`brew install plete` and `apt install plete` ship **dynamic** completion scripts that call back into `plete` at tab time, so repo filters, task and worktree names, and `--branch` values come from your index (not directory listing).

- **bash (Linux):** requires the `bash-completion` package (recommended by the `.deb`).
- **bash (macOS):** install Homebrew `bash-completion@2` and load it in your profile.
- **zsh:** needs `compinit` (default on interactive zsh). Homebrew users should have `eval "$(brew shellenv)"` in `~/.zprofile` / `~/.zshrc`.

### `plete cd` wrapper

The `plete cd` command is a shell function, not a binary subcommand. Add **one line** to `~/.zshrc` or `~/.bashrc` for native `cd` plus wrapper tab completion:

```bash
eval "$(plete init-shell)"
```

Or let plete write that line for you:

```bash
plete install-shell
```

Manual install for other shells:

```bash
plete completions fish > ~/.config/fish/completions/plete.fish
```

Shell scripts can query candidates directly:

```bash
plete complete repos
plete complete branches acme/widget
```

## Moving to tasks

Every checkout now belongs to a task, and the commands that made or registered
checkouts anywhere else are gone. Run `plete import` once: it brings repositories
you registered with `adopt` or `scan` into the store, and moves what `checkout`
and `exec --ephemeral` left under `~/.plete/worktrees` and `~/.plete/ephemeral`
into tasks.

| before | now |
|--------|-----|
| `plete adopt <path>`, `plete scan` | `plete import [path]` |
| `plete checkout <branch>` | `plete worktree add <repo> --branch <branch>` in a task |
| `plete exec <repo> --branch <b>`, `plete path <repo> --branch <b>` | `plete worktree path <name>` |
| `plete exec <repo> --ephemeral` | `plete task new <name> --repo <repo>`, then `plete task delete` |
| `plete sessions` | `plete task open <task>` |
| `plete worktree clean`, `plete worktree rename` | `plete worktree rm`, `plete task delete` |

## Migration from v0.1.x

| v0.1.x | v0.2.0 |
|--------|--------|
| `plete list` | `plete ls` |
| `plete worktree list` | `plete worktree ls` |
| `plete cd` | `plete exec` (subshell) or `plete cd` via init-shell |
| `plete cd --print` | `plete path` |

## What's new in v0.22

Less friction: plete now tells you less, and asks you less. Notifications look
the same everywhere and only push what needs you; the permission defaults let
agents get on with routine work.

### Notifications

- **Emoji-led notifications.** One style table gives every kind an emoji and a
  short title (`❓ question from fix-login`, `✅ fix-login done`, `🚧 fix-login
  blocked`, `🔴 CI failing on #7`), rendered the same on Slack, ntfy and
  desktop, with one line of detail and a link. `[notify.emoji]` overrides an
  emoji per kind; `""` shows none. The kind's emoji is also in
  `PLETE_NOTIFY_EMOJI` for `[notify] command`.
- **Per-task `notify`.** `plete task new --notify` and `plete task notify
  <task> on|off` decide whether a task's questions, blocks, sign-offs,
  permission prompts and done tell you. On by default for a task you start at
  your own terminal, and turned on when you type into or `plete task send` to a
  task there (unless you set it off). A task directly under the assistant no
  longer tells you merely for being there.
- **GitHub events are quiet by default.** An event no `[[assistant.rules]]`
  rule matches goes to the assistant, not to you. `action = "notify"` on a rule
  pushes it; the new `action = "ignore"` drops it. Stuck CI on a PR a task owns
  still tells you.
- **A review tells you when it is ready or has failed**, not when it starts.
- **Nothing is lost.** What was not pushed is logged to
  `$PLETE_HOME/run/notify/suppressed.jsonl` and listed once by `plete brief`
  under "not pushed to the user", with the reason and link.
- **`plete report question --signoff`** is a new report kind for work that
  needs your sign-off.

### Permissions

- **Force pushes are allowed by default**, to an agent's own branch. New
  `[permissions] force_push` (default `true`); `false` denies them under
  `guards`. A force push to a default branch is always denied.
- **`[permissions] push` defaults to `"branches"`**: work tasks push branches
  without a prompt (never default branches).
- **`classifier_context` defaults to `true`.**
- **Pre-approved plete commands.** A work task with a parent has the plete
  commands of every capability it holds pre-approved, not only with
  `task.create`. The capability gate still decides.
- **More read-only `gh`:** `gh pr list`, `gh pr status`, `gh issue view`,
  `gh issue list`, `gh repo view` (`gh api` is not).
- **More default-on assistant capabilities:** `task.create`, `task.send`,
  `task.archive`, `worktree.add`, `review.start`, `project.read`, `repo.clone`
  (`issue.create` was already). `pr.merge`, `task.delete`, `project.delete`,
  `shell.install`, `watch.install`, `repo.import`, `pr.review`, `pr.comment`
  stay opt-in.

### Config keys and deprecations

| Key | Change |
|---|---|
| `[notify.emoji]` `<kind>` | new: `question`, `signoff`, `done`, `blocked`, `stuck`, `review`, `ci`, `mention`, `release`, `budget`, `other`; `""` none. An unknown kind is a config error |
| `[[assistant.rules]]` / `[[notify.rules]]` `action = "ignore"` | new |
| `[permissions] force_push` | new, default `true` |
| `[permissions] push` | default now `"branches"` (was `"ask"`) |
| `[permissions] classifier_context` | default now `true` (was `false`) |
| `PLETE_NOTIFY_EMOJI` | new, in the environment of `[notify] command` |
| `plete task new --notify`, `plete task notify` | new |
| `plete report question --signoff` | new |

No key is deprecated in v0.22. The v0.17 deprecations (`plete manager ...`,
`[managers]`, `[permissions.manager]`, `[models] manager`, `manager.*`
capabilities) are still read and still print their deprecation line.

No dependency updates were merged since v0.21.

### Changed defaults, and how to get the old behaviour back

Explicit config always wins, so a key you already set is unaffected.

| You get now | To restore v0.21 |
|---|---|
| GitHub events go to the assistant, not to you | add `[[assistant.rules]]` with `action = "notify"` for the events you want pushed |
| A task tells you only when its `notify` is on | `plete task notify <task> on`, or `--notify` at creation |
| Force pushes allowed on an agent's own branch | `[permissions] force_push = false` (with `guards = true`) |
| Pushes to branches without a prompt | `[permissions] push = "ask"` |
| Classifier context on | `[permissions] classifier_context = false` |
| Assistant holds `task.create`, `task.send`, `task.archive`, `worktree.add`, `review.start`, `project.read`, `repo.clone` | list the ones to take away in `[assistant] deny` |

**Upgrading to v0.22.0:** the index moves from **schema v21 to v22** the first
time any v0.22 command opens it (v22 adds a per-task `notify` column, empty:
not decided, so by who started the task). plete first copies the index to
`$PLETE_HOME/backups/index-v21-<unix time>.db`. **Builds older than v0.22
refuse the index afterwards**, so upgrade every plete you run at once, the one
`plete watch` runs included.

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Check the changed defaults above** and restore any you do not want.

## What's new in v0.21

Standing agents: a long-running task with no repo can now be sent watch events
by rule, read everything without being able to change it, be woken on a timer,
and be rotated onto a fresh session when its context has grown old. The recipe
is in [Standing agents](#standing-agents).

### Watch rules

- **Rules to any task.** `action = { task = "slug" }` (or `"task:<slug>"`; the
  older `manager:<slug>` is the same action) sends the event to the active task
  of that slug, of any profile. With no active task of that slug it goes to the
  assistant, as before.
- **`authors` and `reasons` filters** on a rule: lists of case-insensitive `*`
  globs, empty meaning any. An author is looked up with one `gh` call per PR,
  once ever (cached in `$PLETE_HOME/watch-authors.json`), and only when an
  `authors` rule comes to the event.

### Reading across tasks

- **`plete.read`** is a new capability, never given by default: a task that
  holds it may read every task, report, PR and project (`plete task
  ls|tree|show|last|path|prs`, `plete show`, `plete projects ls`), not only
  those below it. Anything that changes something still reaches only the
  task's own subtree. `plete agents` marks such a profile `[reads everything]`.

### Wake-ups and rotation

- **Timed wake-ups.** `wake = "15m"` in a profile, `plete task new --wake 15m`
  or `plete task wake <task> 15m|off`: when the task has sat idle that long,
  `plete watch` sends it `wake: check your queue`. It never stacks and never
  wakes a paused or stopped task (a budget-paused one included, so a standing
  agent wants `budget_mode = "off"`).
- **Session rotation.** `rotate = { turns = 200, hours = 6 }` in a profile: once
  the session is that old, and the agent is idle, `plete watch` ends it and
  starts a fresh one in the same task, told to read `notes/STATE.md` first.
  That file is the convention that carries a task across a rotation.

### Config keys and deprecations

| Key | Change |
|---|---|
| `[[assistant.rules]]` `action = { task = "slug" }` / `"task:<slug>"` | new (`manager:<slug>` still works, same action) |
| `[[assistant.rules]]` `authors`, `reasons` | new: lists of `*` globs |
| profile frontmatter `wake` | new: `"15m"`; `--wake` on `plete task new` wins |
| profile frontmatter `rotate` | new: `{ turns = 200, hours = 6 }` |
| `[tasks] min_wake` | new: shortest wake interval, default `"1m"` |
| capability `plete.read` | new, by name only |

No key is deprecated in v0.21. The v0.17 deprecations (`plete manager ...`,
`[managers]`, `[permissions.manager]`, `[models] manager`, `manager.*`
capabilities) are still read and still print their deprecation line.

Also in v0.21: the apt package build no longer fails for want of `apt-utils`
(#170); this affects the release pipeline only. No dependency updates were
merged since v0.20.

**Upgrading to v0.21.0:** the index moves from **schema v20 to v21** the first
time any v0.21 command opens it (v21 adds the wake and per-session turn
columns, empty). plete first copies the index to
`$PLETE_HOME/backups/index-v<old>-<unix time>.db`, named for the version it was
(v20 from v0.19 or v0.20). **Builds older than v0.21 refuse the index
afterwards**, so upgrade every plete you run at once, the one `plete watch`
runs included.

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Install the watcher for wake-ups:** `plete watch install`. Wake-ups and
   rotation are sent by `plete watch`; without it running they never fire.
4. **To run a standing agent,** follow the recipe in
   [Standing agents](#standing-agents).

## What's new in v0.20

Each task's tag in the TUI now shows the agent profile it was started as, in
that profile's own colour.

### Profile tags

- **The tag is the profile.** In place of a bare "task", a task's tag is the
  profile it was started as (`default` when none was recorded), cut to fit.
  A task row holds no other change.
- **`color` in a profile's frontmatter** sets the tag's colour: a terminal
  colour's name (`red`, `lightblue`), a 256-colour index (`0`-`255`) or
  `#rrggbb`. A bad value makes the profile broken, like any bad key. Unset,
  `planner` and `default` have fixed colours and any other profile gets one
  picked from its name, always the same, from hues no status uses.
- **`plete agents` and `plete agents show`** show the colour (a COLOR column;
  `(auto)` for one picked from the name), and `plete agents ls --json` has a
  `color` field. `plete task ls` has a PROFILE column.

### Config keys and deprecations

| Key | Change |
|---|---|
| profile frontmatter `color` | new: `"red"`, `"147"` or `"#d78700"`; unset picks one |

No key is deprecated in v0.20. The v0.17 deprecations (`plete manager ...`,
`[managers]`, `[permissions.manager]`, `[models] manager`, `manager.*`
capabilities) are still read and still print their deprecation line.

Also in v0.20: the apt package build no longer fails for want of `apt-utils`
(#170); this affects the release pipeline only. No dependency updates were
merged since v0.19.

**Upgrading to v0.20.0:** there is **no index schema change**. The index
stays at **schema v20**, so v0.19 and v0.20 read the same index and no new
backup is made. From v0.18 or older the first v0.20 command migrates the
index to v20 as v0.19 did (from v19, or from v16 for v0.17 and older), with
the same automatic copy to `$PLETE_HOME/backups/index-v<old>-<unix time>.db`
first; **builds older than v0.19 refuse the index afterwards**, so upgrade
every plete you run at once, the one `plete watch` runs included.

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Set a profile colour** by adding `color = "..."` to the profile's
   frontmatter, for example `color = "#d78700"`, `color = "lightblue"` or
   `color = "147"`. Nothing changes until you do.

## What's new in v0.19

A task can now be linked to a GitHub issue, made from one, and kept in step
with it: the issue tree and the task tree follow each other, and archiving a
done task can say so on its issue.

### Issue-linked tasks

- **`plete task new <name> --issue`** links a task to a GitHub issue.
  `--issue 12`, `o/r#12` or the issue's URL links one that exists and writes
  nothing to GitHub; a bare `--issue` (after the name) **makes** the issue in
  the first `--repo`, assigned to you, with the `--prompt` as its body. The
  issue goes into the brief as untrusted data, the branch defaults to
  `<number>-<name>`, and the agent is told to put `Closes o/r#12` in its PR.
  plete never makes or applies labels.
- **Sub-issues and sub-tasks follow each other.** A task made with `--parent P`
  where P has an issue gets a sub-issue of it (`--no-issue` opts out); linking
  an issue that has a parent makes the new task report to the live task that
  holds the parent. When something stops this (no `--repo`, a read-only
  repository, a different owner, GitHub's limits) the task is made anyway and
  one `plete: note:` line says why.
- **`issue.create` capability.** Needed to make an issue. The assistant holds
  it without it being listed; `[assistant] deny = ["issue.create"]` takes it
  away. It is never in a default grant: give a task it with
  `--allow issue.create` or `plete task grant`.
- **State sync.** A closed issue shows in `task ls` (`#12✓`), `task show` and
  the TUI; it never archives or stops the task. It is refreshed from what
  plete already sees (an issue `state_change` notification, a task's PR
  merging or closing in `plete watch`, and a 10-minute-throttled read in
  `task show`); there is no new polling.
- **Archive.** `plete task archive <task> [--comment-issue | --close-issue]`,
  or `[tasks] on_archive_issue = "none" | "comment" | "close"`, says the task
  is done on its issue, or also closes it. It acts only on a done task, when
  you hold `issue.create`, the repository is writable and the issue is open;
  a GitHub failure is a warning and never blocks the archive.
- **TUI.** A task's row shows its issue number (dim once closed), the line
  under it the issue, and `B` opens it in the browser.

### Config keys and deprecations

| Key | Change |
|---|---|
| `[tasks] on_archive_issue` | new: `"none"` (default), `"comment"`, `"close"` |
| `[assistant] deny` | new, default `[]`; `["issue.create"]` takes away what is on by default |
| `issue.create` capability | new |
| `task new --issue`, `--no-issue`; `task archive --comment-issue`, `--close-issue` | new flags |
| TUI `B` | new: open the task's issue |

No key is deprecated in v0.19. The v0.17 deprecations (`plete manager …`,
`[managers]`, `[permissions.manager]`, `[models] manager`, `manager.*`
capabilities) are still read and still print their deprecation line.

**Upgrading to v0.19.0:** the index moves from **schema v19 to v20** the first
time any v0.19 command opens it: **v20** adds the `task_issues` table, one
issue per task. Before anything changes the index is copied to
`$PLETE_HOME/backups/index-v19-<unix time>.db`, and the migration is refused
if the copy cannot be made. **v0.18 and older refuse the index afterwards**,
so upgrade every plete you run at once, the one `plete watch` runs included.
(From v0.17 or older the index goes from v16 to v20 in the same step, with
the same kind of backup.)

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Issue-linked tasks:** nothing changes until you ask. Make or link one
   with `plete task new <name> --repo R --issue` (or `--issue 12` for an
   existing issue). To have archiving tell the issue, set
   `[tasks] on_archive_issue = "comment"` or `"close"`.

## What's new in v0.18

Budgets get modes, including one where a classifier decides what to do at a
limit; profiles can be warmed up once and every later task forks the result;
and a dev build can no longer be pointed at your real home by mistake.

### Budgets

- **`[budget] mode = "on" | "off" | "auto"`.** `on` (the default) is the
  behaviour you know: warn at 80%, pause at 100%. `off` records limits and
  enforces nothing. `auto` has a small classifier decide at 80% and 100%
  whether to grow the limit, stop the task or ask.
- **Per task and per profile.** `plete task new --budget-mode on|off|auto`, a
  profile's `budget_mode`, or `plete task budget <task> --mode
  on|off|auto|inherit`. Tasks below inherit unless they set one.
- **A safety net for `auto`.** `max_grows` (default 3) and `max_growth`
  (default 3, a multiple of what a person set); past either, `auto` acts as
  `on` and the parent is told once. A classifier that fails leaves you with
  `on` for that crossing.
- **Visible.** `plete task budget` and `plete task show` print the mode, where
  it comes from, the grows used and the last decision; the TUI shows `BUDGET
  OFF` and `↑n` for a grown `auto` task.

### Warm-up

- **`[warmup]` in a profile** builds one read-only exploration of a repo or
  project; later tasks of that profile start as a **fork** of it instead of
  exploring again. `[warmup.refresh]` says when it goes stale.
- **`plete warmup ls|show|refresh|clear`** list, read, rebuild and delete
  warm-ups; `plete task new --cold` skips one for a single task.
- **It never blocks a task**: a failed or slow warm-up starts the task cold.
  The saving is mostly time, not tokens ([Session warm-up](#session-warm-up)).

### Safety

- **Home guard.** A dev build refuses `PLETE_NEW_HOME`, `PLETE_HOME` and
  `JEET_HOME` when they name your real `~/.jeet` or `~/.plete`, at first use,
  not only at index migration.
- **apt.** The release workflow installs `apt-utils` before it builds the apt
  repository, so the apt publish step works again.

### Config keys and deprecations

| Key | Change |
|---|---|
| `[budget] mode` | new: `on` (default), `off`, `auto` |
| `[budget] max_grows` | new, default 3 |
| `[budget] max_growth` | new, default 3 |
| `[budget] classifier_model` | new, default `haiku` |
| `[budget] classifier_command` | new; default is the harness's tool-less mode, other harnesses need it set |
| `[budget] classifier_timeout_secs` | new, default 90 |
| profile `budget_mode` | new |
| profile `[warmup]`: `prompt`, `per`, `max_turns`, `timeout`, `max_base_tokens` | new |
| profile `[warmup.refresh]`: `every`, `commits`, `lines`, `paths` | new |
| `task new --budget-mode`, `--cold`; `task budget --mode`; `plete warmup …` | new flags and commands |

No key is deprecated in v0.18. The v0.17 deprecations (`plete manager …`,
`[managers]`, `[permissions.manager]`, `[models] manager`, `manager.*`
capabilities) are still read and still print their deprecation line; v0.17
said they would go in this release, and they have not.

**Upgrading to v0.18.0:** the index moves from **schema v16 to v19** the first
time any v0.18 command opens it: **v17** records the session a task's first
start forks, **v18** a task held for a warm-up build, and **v19** the budget
mode columns. Before anything changes the index is copied to
`$PLETE_HOME/backups/index-v16-<unix time>.db`, and the migration is refused
if the copy cannot be made. **v0.17 and older refuse the index afterwards**,
so upgrade every plete you run at once, the one `plete watch` runs included.

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Budgets:** nothing changes until you choose. To turn them off, set
   `[budget] mode = "off"`; to let the classifier decide, `mode = "auto"`.

## What's new in v0.17

The explorer grows panes, a file viewer and finders; any task can have tasks
under it; agent profiles arrive and managers retire; and plete can start a
review for you when one is asked for.

### Explorer

- **Folders open in place, as a tree**, and the hint bar shows only the keys
  that apply (`F1` lists them all).
- **`ctrl-t` jumps to a root**: the worktree, the task's directory, its
  project folder or the worktrees. **`ctrl-n` finds a file** anywhere under
  the root by a few of its letters.
- **Two panes.** `ctrl-v` splits into two explorers side by side, `ctrl-l`
  switches. `⏎` shows a file in the other pane, `e` edits it in `$VISUAL` /
  `$EDITOR` in a tmux split (falling back when tmux is gone), and `ctrl-f`
  shows the diff against the default branch in the other pane
  ([Explorer](#the-explorer)).

### Agents and planners

- **Subtasks anywhere.** Any task under the assistant may have tasks under it,
  to any depth. Its grant passes on, its subtasks report to it, and it
  answers or escalates their questions ([Reporting to the
  parent](#reporting-to-the-parent)). A task with tasks under it folds in the
  TUI (▾/▸), and `n` makes a task under any of them.
- **`[tasks]` keys.** `max_depth` (unset: no limit), `max_children` (default 6),
  `default_budget`, `default_allow` and `held` all live in `[tasks]`; the old
  `[managers]` keys are still read where `[tasks]` does not set them.
  `[managers] manager_default` and `[permissions.manager]` matter only for
  old-style manager rows, which are no longer made, and are kept for one
  release.
- **Task tree verbs.** `plete task tree|show|grant|budget|pause|resume|stop`
  work on any task and its subtree. They need `task.grant` and `task.stop`;
  `manager.grant` and `manager.stop` are read as those, and `manager.create`
  as `task.create`.
- **Agent profiles.** `plete agents` lists, shows, creates and edits profiles
  (instructions, model, grant, budget, skills, MCP servers, environment), and
  `plete task new --agent <profile>` starts a task as one
  ([Agent profiles](#agent-profiles)). The built-in `planner` profile is what
  a manager was.
- **Project shared docs.** A project's `docs/` folder holds what its tasks
  know and keep for the tasks after them; tasks whose grant holds
  `project.write` (in the default grant) may edit it ([Projects](#projects)).
- **Managers become planners.** On upgrade every manager turns into a task
  started as `planner`, keeping its place, grant, budget, `max_children` and
  children. Its worktrees are no longer read-only, it may commit and push, and
  it gets no `BRIEF.md`. At its first start its plete-written manager
  `AGENTS.md` is replaced by the project's `PROJECT.md` (or removed) and the
  manager skill by the task skill; files you edited are kept. The assistant's
  `plete-managers` skill is replaced by `plete-planners`, and `manager:<slug>`
  watch rules find planner tasks.
- **`plete manager …` is deprecated.** `manager new` makes a planner task,
  `manager ls` is `task tree`, and the rest are the `task` verbs; each
  prints a deprecation line and they go in the next release. The new-task
  form (`n` in the agents tab) offers ‹planner› where it offered ‹manager›.

### Auto-review

- **`action = "review"`** on an `[[assistant.rules]]` rule starts the review
  of a `review_requested` PR itself, once per PR head, within `[review]`'s
  limits ([Watching GitHub](#watching-github)).
- **`[watch] notifications_interval_secs`** (default 60; `0` means no faster
  than `interval_secs`) polls notifications on a faster tick than checks and
  projects, so a review request is seen in about a minute.

### Search

`plete search` is unchanged from v0.16, except that planner tasks, which
were managers, are searched like any work task.

### Config keys and deprecations

| Key | Change |
|---|---|
| `[tasks] max_depth` | now unset by default: no depth limit |
| `[tasks] max_children` | default 6 |
| `[tasks] default_budget`, `default_allow`, `held` | new; replace the `[managers]` equivalents |
| `[watch] notifications_interval_secs` | new, default 60 |
| `[[assistant.rules]] action = "review"` | new |
| `[managers]`, `[permissions.manager]`, `[models] manager` | deprecated; still read where `[tasks]` does not set them, **removed in the next release** |
| `plete manager …`, `manager.*` capabilities | deprecated aliases of the `task` verbs and `task.*`; removed in the next release |

**Upgrading to v0.17.0:** the index moves from **schema v14 to v16** the
first time any v0.17 command opens it: **v15** records the agent profile a
task is started as, and **v16** turns every manager into a work task started
as `planner`. Before anything changes the index is copied to
`$PLETE_HOME/backups/index-v14-<unix time>.db` (under `~/.jeet` if that is
still your home), and the migration is refused if the copy cannot be made.
**v0.16 and older refuse the index afterwards**, so upgrade every plete you
run at once, the one `plete watch` runs included.

After upgrading:

1. **`brew upgrade plete`** (`sudo apt upgrade plete` on Debian and Ubuntu).
   A tap user still on jeet needs `brew trust peterddod/plete` first.
2. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new skills and settings.
3. **Re-run `plete watch install`** to get the faster notifications tick.
4. To turn on auto-review, add this rule **before** any existing
   `review_requested` rule, since the first match wins:

   ```toml
   [[assistant.rules]]
   on = ["review_requested"]
   action = "review"
   ```

## What's new in v0.16

jeet is now **plete**, and it can search your documents.

### Renamed to plete

- **The binary, package, tap and apt repository are called plete.** The
  repository is [peterddod/plete](https://github.com/peterddod/plete); the
  old URLs redirect, except the apt repository, which moves to
  `https://peterddod.github.io/plete` (rerun the installer once, or edit
  `/etc/apt/sources.list.d/jeet.list`). See [Renamed from jeet](#renamed-from-jeet).
- **`jeet` keeps working.** Homebrew installs `bin/jeet` as a link to
  plete, and the deb a `/usr/bin/jeet` link, so running agents' hooks,
  launchd jobs and the line in your shell rc carry on across the upgrade.
  `brew upgrade` moves a `jeet` install to `plete` on its own; the deb
  replaces the `jeet` package.
- **Two homes.** Existing tasks, projects, reviews, the index and config stay
  in `~/.jeet` and are read from there; new tasks, projects, reviews and
  clones go to `~/.plete`. Everything that names plete reads the old name
  too: `JEET_*` variables, `jeet-*` tmux sessions, `.jeet/` markers, `refs/jeet`,
  `jeet://` links and keyring entries.
- **`plete migrate-home`** moves everything left in `~/.jeet` to `~/.plete`,
  when you choose to. It backs up first, prints its plan and what may break
  (running sessions especially), needs `--yes`, refuses while agent sessions
  are alive unless `--force`, can be run again if interrupted, and leaves
  `~/.jeet` as a link to `~/.plete`.
- **`pt`, if you want it.** `plete alias install` makes `pt` a short name for
  plete in `~/.local/bin` or `~/bin`; `plete alias status|uninstall` check and
  remove it. No package ships `pt`, and it never replaces another `pt`.
- **`plete doctor`** lists what still runs under the old name: old launchd
  jobs, `jeet-*` tmux sessions, `.jeet/` markers, the line in your shell rc.

### Search

- **`plete search <question>`** finds the notes, briefs, reports, plans,
  design docs and READMEs that answer a question in plain language, ranked
  by BM25 over their sections, with the best passages of each
  ([Search](#search)). `--in`, `-n`, `--json`, `--status` and `--reset`.
- **What it searches follows the caller**: the user and the assistant see
  everything; a task sees its own folder, the tasks below it, their projects
  and repositories, never the assistant's notes or a task above it.
- `[search] exclude` and `[search] exclude_repos` leave paths and
  repositories out ([Searching documents](#searching-documents)).

### Permissions

- **`assistant.interrupt`**: a task or manager granted it by name can push a
  report or message straight into the assistant's session with
  `plete report <kind> --interrupt "…"` or `plete task send assistant
  --interrupt "…"`. No default grant includes it; without it the message
  waits in the inbox as before
  ([Letting a task interrupt the assistant](#letting-a-task-interrupt-the-assistant)).

### Development

- A development build refuses to migrate the index in the account's real
  home, even with a faked `$HOME`: only `PLETE_ALLOW_DEV_MIGRATE=<index path>`
  lets it. The test suite drops every inherited `PLETE_*` and `JEET_*`.

## What's new in v0.15

Reviews that wait to be opened, one session per task, and no restrictions
you did not ask for.

### Reviews

- **Starting a review opens nothing.** `jeet review <pr>` prints the review's
  worktree path on stdout and, on stderr, the commands that reach it; it no
  longer opens the diff viewer or a shell. `jeet review <pr> --open` brings
  back the old behaviour ([Reviewing](#reviewing)).
- **`jeet review open|diff|explore <review>`**: `open` resumes the review
  agent's session (as `jeet task open <review>` does; `--session` picks one),
  `diff` shows the PR's diff in jeet and `explore` opens the explorer in its
  worktree. The review argument completes from review slugs; an unknown name
  says there is no such review, and `diff`/`explore` refuse an archived one.
- **Deep links** `jeet://review/<slug>/diff` and `jeet://review/<slug>/explore`
  open the tasks screen on the review, then its diff or explorer.

### Sessions

- **One session per work task and manager**, as a review already had. jeet
  keeps the session a task resumes, set when it starts and moved on by
  `/clear` or a compact; older sessions stay as history. `jeet task open`,
  `jeet task restart` and `jeet task last` use it.
- **No session picker.** `⏎` on a task in the tasks tab resumes its one
  session; the tasks tab's session picker, the explorer's `ctrl-s` sessions
  overlay and `jeet task open --session` are gone. `jeet review open
  --session` and the assistant's sessions (`C`, `jeet chat --new`) are
  unchanged.

### Permissions

- **Restrictions are opt-in** ([Restrictions are opt-in](#restrictions-are-opt-in)).
  - A new task or manager is granted every capability, held ones included
    (`pr.merge`, `pr.comment`, `pr.review`, `task.delete`); before, a task
    got `worktree.add` and a manager nothing. What a task may do is still
    bounded by every task above it, ending at `[assistant] allow`, and by its
    subtree. A held capability may now be named in a default you set.
  - No agent gets deny rules in its harness settings by default: the
    assistant, tasks, managers, reviews and the setup agent. The one
    exception: a task with a parent is still denied the `gh` commands of
    capabilities the tasks above it lack. The PR policy's denies (`gh pr
    ready` under `draft`, `gh pr create` under `ask`) stay.
  - A review's jeet commands are checked as if run by whoever asked for the
    review (the requesting task, or the assistant); before, reviews were
    read-only.
  - A task with a parent may run `jeet notify`.
- **To restrict again:** `[managers] worker_default` / `manager_default`,
  `--allow` or `jeet manager grant` narrow a grant; `[permissions] guards =
  true` puts back the old denies for every agent (force-pushes, merges
  outside `jeet pr merge`, default-branch pushes, `gh repo edit`, `gh
  secret`, `gh api` DELETE, and commits and pushes for managers); `[review]
  read_only = true` puts back read-only reviews; `[permissions.review]` adds
  rules for review agents.
- Fixes: a review whose requester is gone is refused rather than allowed; a
  forgotten session is not resumed as a task's one.

v0.15.0: #134–#136, #138.

### New and changed config keys

| Key | Default | |
|-----|---------|---|
| `[permissions] guards` | `false` | new; `true` denies force-pushes, merges, default-branch pushes and the like |
| `[review] read_only` | `false` | new; `true` limits reviews to reading and denies them pushes |
| `[permissions.review] allow`, `deny` | `[]` | new; Claude Code rules for review agents |
| `[managers] worker_default` | every capability (was `["worktree.add"]`) | set it to restrict |
| `[managers] manager_default` | every capability (was `[]`) | set it to restrict |
| `[managers] held` | `[]` | held capabilities may now appear in a default; granting one is still logged and announced |

**Upgrading to v0.15.0:** the index moves from **schema v13 to v14** the
first time any v0.15 command opens it, one additive step: **v14** a task's
own session (`tasks.session_id`). A task from before v14 resumes its latest
session until its next start. Before anything changes the index is copied to
`$JEET_HOME/backups/index-v13-<unix time>.db`, and the migration is refused
if the copy cannot be made. **v0.14 and older refuse the index afterwards**,
so upgrade every jeet you run at once, the one `jeet watch` runs included.

What changes by default:

- Agents lose the deny rules jeet used to write for them once they restart.
  Set `[permissions] guards = true` (and `[review] read_only = true`) first
  if you want them kept.
- Existing tasks and managers keep the grant they were made with; new ones
  get every capability unless `[managers] worker_default` /
  `manager_default` say otherwise.
- `jeet review <pr>` no longer opens anything; scripts that relied on it
  `cd`ing should use the printed path or `--open`.

After upgrading:

1. **`brew upgrade jeet`** (on macOS; `sudo apt upgrade jeet` on Debian and
   Ubuntu), so every jeet, the one `jeet watch` runs included, is v0.15.
2. Optionally set `guards`, `read_only` or the grant defaults (`jeet setup`).
3. **Restart agents** with `jeet task restart <slug>`, the assistant
   included, so they get the new settings and rules.

## What's new in v0.14

Quieter messaging, notifications that reach you wherever you are, and a
setup chat that walks you through plete's config.

### Messaging

- **Wake repair.** An agent whose wake channel is gone (started before the
  channel existed, its watcher died, or Claude Code refused it three times)
  is repaired by the next `plete watch --once` poll: once it is idle, has no
  unsent text and nobody has typed in its window for two minutes, plete ends
  it and resumes the same session in place. At most once per session per
  day, logged in the assistant's `actions.log`; `plete doctor wake` shows
  each session's channel. A Stop now leaves the queue to a live watcher, and
  a refused channel backs off (10 minutes, then an hour) before it is tried
  again. `[harness] wake_repair = "off"` turns all of that off
  ([Messaging an agent](#messaging-an-agent)).
- **Quiet rendering.** What is queued for the assistant and managers is
  posted by class: questions, blocks and answers whole; a `done`, a `plete
  task send` and a `plete watch` batch as one line each; `progress` and
  `status` folded into a digest that waits up to `digest_mins`. `plete show
  r123` / `plete show m45` print any of them whole. Work tasks still get
  everything in full ([Quiet messages](#quiet-messages-for-the-assistant-and-managers)).
- **No question is lost.** An ask left unanswered for `reask_mins` is posted
  again, whole, to whoever holds it; after `escalate_mins` you are notified.
- **The assistant is off the push path.** Reports, sends, watch events and
  asks addressed to the assistant are kept, not pushed into its sessions.
  When you next prompt it, its hook adds one line, unseen by you, saying
  what is new; `plete brief` prints it (`--all` for the last 30 days).
  `[assistant] push = true` brings back the old behaviour
  ([The assistant off the push path](#the-assistant-off-the-push-path)).

### Notifications

- **The notifier.** Every notification is queued in
  `$PLETE_HOME/run/notify/outbox.jsonl` and sent by `plete notify serve`,
  which `plete notify install` keeps running (launchd `dev.plete.notify` on
  macOS, systemd `plete-notify.service` elsewhere). Backends: `desktop`
  (the default), `command`, `slack` and `ntfy`. `[[notify.rules]]` pick
  what is sent by kind, level and task; past `max_per_hour` (6) the rest of
  the hour folds into one "N more" (listing the titles as shown); the same thing for the same reason is
  sent once ([Notifications](#notifications)).
- **Core events.** plete itself tells you of a question, block or done from
  a task directly under the assistant, or one started for you (`plete task
  new --for-user`), anything stuck (a
  block open past `stuck_blocked_mins`, CI failing `stuck_ci_failures` times
  in a row, a budget used up, an agent that ended without `done`, an agent
  that failed to start) and every ask still open after `escalate_mins`.
  `plete task new --quiet` holds back a task's questions and done (stuck
  and escalated asks still notify); `[notify] events = false` turns them
  all off.
- **Deep links.** `plete open plete://task/<slug>` (also `review/<slug>`,
  `review/<slug>/diff|explore`, `report/<id>`) brings up the tasks screen on it, switching tmux or
  starting a terminal (`[notify] terminal`). `plete notify install-link`
  makes the system open `plete://` links, so a click in a notification,
  browser or Slack works ([Links](#links)).
- **Slack**: a direct message from your own Slack app, with buttons for the
  PR and its checks and the command that answers it. `plete notify
  slack-manifest`, then `plete notify setup slack`; the bot token lives in
  the OS keyring ([Slack](#slack)).
- **ntfy**: a push to an ntfy topic for your phone, questions and stuck work
  at high priority. `plete notify setup ntfy` suggests a random topic: on
  ntfy.sh a topic is public to whoever knows its name, so keep it
  unguessable or use an access token ([ntfy](#ntfy)).

### `plete setup`

- **The setup chat.** `plete setup` opens a setup agent (tmux session
  `plete-setup`) that goes through plete a topic at a time (repos, harness,
  permissions, PR policy, the assistant, managers, reviews, watching,
  notifications, instructions) and stages changes. `plete setup apply` shows
  each one as a diff and asks y/N/q, backing up what it replaces under
  `~/.plete/backups/setup-<stamp>/`; `plete setup status` and `discard` too
  ([Setup](#setup)).
- **Permissions.** `[permissions] push = "branches"` lets work tasks push
  their branches (`git push origin …`, `-u`, `--force-with-lease`) without
  a prompt; default branches and plain force stay denied. The force-push
  deny no longer catches `--force-with-lease`. New built-in denies for
  every gated agent: `gh repo edit`, `gh secret`, `gh api` DELETE. Read-only
  `gh pr view/checks/diff` and `gh run view/list` are allowed.
  `[permissions.task|manager|assistant]` add your own Claude Code rules
  ([Permission rules for agents](#permission-rules-for-agents)).
- **PR policy.** `[tasks] pr = "auto" | "draft" | "ask"` (default `draft`),
  per project in `project.toml`, or per task with `plete task new --pr`
  ([Pull requests from tasks](#pull-requests-from-tasks)).
- **`[models]`** sets the model for the assistant, managers, tasks and
  reviews ([Models](#models)).
- **Template overrides.** A file under `~/.plete/templates/{root,worker}/`
  replaces the template plete ships for new homes and task skills
  ([Template overrides](#template-overrides)).

### TUI keys

- Reviews: `⏎` opens the review's session, `R` reruns it; the review menu
  is gone.
- Projects: on a project row `n` starts a task in it, `N` makes a project,
  `E` edits, `D` deletes; the `P` panel is gone, and `plete projects` opens
  the projects tab.
- Agents: `y` answers the open question, `I` reads the node's reports,
  `z`/`Z` pause and resume, `i` is the assistant's inbox as elsewhere, `⌫`
  backs out.
- Explorer: `⌫` on an empty filter leaves the folder. Diff viewer: `q` goes
  back.
- The hint bar shows only the keys the row under the cursor takes.

### Fixes

- **Index migrate guard.** A development build (a debug build, or one run
  from a cargo `target/` directory) refuses to migrate the default
  `~/.plete` index, which the installed plete could then no longer open. Use
  `PLETE_HOME=$(mktemp -d)`, or `PLETE_ALLOW_DEV_MIGRATE=1`.
- **Startup trust race.** With `[harness] auto_trust`, Claude Code redrew
  the trust prompt back to "No" just after plete pressed Down, and the Enter
  was lost. plete now waits for a steady "Yes" before Enter, retries once,
  and otherwise files a `start failed` report to the parent and leaves the
  prompt to you. Accepting takes about 0.6s longer.
- Flaky tests: the waiter, notify and status lock tests, the explorer's PR
  list test and the review upgrade post-step tests.

v0.14.0: #105, #107–#129.

### New config keys

| Key | Default | |
|-----|---------|---|
| `[messages] render = { assistant, managers }` | `"quiet"` each | or `"full"` |
| `[messages] digest_mins` | 15 | how long a digest waits |
| `[messages] reask_mins` | 15 | re-post an open ask; 0 never |
| `[messages] escalate_mins` | 60 | notify you of an open ask; 0 never |
| `[notify] via` | `["desktop"]` | `desktop`, `command`, `slack`, `ntfy`; `[]` none |
| `[notify] command` | | for `via = ["command"]` |
| `[[notify.rules]]` kind, level, task, action | | first match decides |
| `[[assistant.rules]]` `action` | `assistant` when none matches | `assistant`, `task`, `review`, `notify`, `ignore`, `task:<slug>` |
| `[notify.emoji]` `<kind>` | per kind | `question`, `signoff`, `done`, `blocked`, `stuck`, `review`, `ci`, `mention`, `release`, `budget`, `other`; `""` none |
| `[notify] max_per_hour` | 6 | 0 never folds |
| `[notify] events` | `true` | plete's own question/block/stuck notifications |
| `[notify] stuck_blocked_mins` | 30 | a block open this long is stuck |
| `[notify] stuck_ci_failures` | 2 | failed CI runs in a row that are stuck |
| `[notify] terminal` | platform's | for `plete open`; `none` never starts one |
| `[notify.slack] user` | | your Slack member id |
| `[notify.ntfy] server`, `topic` | `https://ntfy.sh`; no topic | |
| `[harness] wake_repair` | `"auto"` | `"off"` for no repairs |
| `[permissions] push` | `"branches"` | `"ask"` prompts for every push |
| `[permissions] classifier_context` | `true` | `false` turns it off |
| `[permissions] force_push` | `true` | `false` denies force pushes under `guards` |
| `[permissions.task\|manager\|assistant] allow`, `deny` | `[]` | Claude Code rules |
| `[tasks] pr` | `"draft"` | `"auto"`, `"ask"`; also per project |
| `[models] assistant`, `manager`, `task`, `review` | the agent's own | |
| `[assistant] push` | `false` | `true` pushes as before |
| `[assistant] deny` | `[]` | takes away what is on by default (`issue.create`, `task.create`, `task.send`, `task.archive`, `worktree.add`, `review.start`, `project.read`, `repo.clone`) |
| `[tasks] on_archive_issue` | `"none"` | `"comment"`, `"close"` |

**Upgrading to v0.14.0:** the index moves from **schema v9 to v13** the first
time any v0.14 command opens it, in four additive steps: **v10** a task's own
PR policy (`plete task new --pr`), **v11** who started a task, its quiet flag
and whether a block was told of as stuck (for `[notify] events`), **v12** the
`setup` kind for the setup agent, and **v13** what the ask sweep has done
with each open ask (every ask from before counts as done both ways, so an
upgrade sends nothing at once). Before anything changes the index is copied
to `$PLETE_HOME/backups/index-v9-<unix time>.db`, and the migration is refused
if the copy cannot be made. **v0.13 and older refuse the index afterwards**,
so upgrade every plete you run at once, the one `plete watch` runs included.

What changes by default:

- The assistant's sessions are no longer pushed to (`[assistant] push =
  false`); the hidden line and `plete brief` replace it. The assistant's
  existing `AGENTS.md` is not rewritten: add a line about `plete brief` by
  hand if you want one.
- The assistant and managers get quiet rendering.
- **Wake repair resumes unwatched sessions once after upgrading.** Agents
  started by an older plete, the assistant's included, are resumed in place
  by `plete watch` once each is idle and you have been away from its window
  two minutes. The conversation is kept; background shells and subagents
  it left running end.
- Past 6 notifications an hour, the rest fold into one.
- `[assistant] allow` needs nothing new.

After upgrading:

1. **`brew upgrade plete`** (on macOS; it updates the binary `plete watch`
   runs). Every plete at once.
2. **`plete notify install`**, so the sender runs. Desktop and `command`
   work without it; Slack and ntfy need it.
3. Optionally **`plete notify setup slack`** (after creating the app from
   `plete notify slack-manifest`) or **`plete notify setup ntfy`**, add it to
   `[notify] via`, then **`plete notify test`**.
4. **`plete setup`**, to turn on `[permissions] push = "branches"`, which is
   off by default, and anything else you want; `plete setup apply` writes it.
5. **Restart agents** with `plete task restart <slug>`, the assistant
   included, so they get the new settings, rules and hooks.
6. Optionally **`plete notify install-link`**, for clickable `plete://`
   links. Run it again if the plete binary moves.

Not yet verified: whether desktop notifications sent from the launchd sender
show on macOS (check with `plete notify test` after step 2), and whether
Slack lets a `plete://` link be clicked (if it refuses the message, plete
sends it again without the link, keeping the `plete open` line).

## What's new in v0.13

Reviews stop being tasks: a review is its own thing, with its own table in
the index.

- **A review is not a task.** One per pull request (a repository and a PR
  number), with exactly one worktree and one session, flat: no parent, no
  tasks under it, no brief, grants or project. `plete review` finds or makes
  it as before, and `plete task open|archive|unarchive|delete|path|send|
  restart review-<repo>-<number>` still take its name. It is in no task
  list, tree, manager or project; the [reviews tab](#the-reviews-tab) lists
  it, and there `a` archives it and brings it back (`A` toggles the archived
  ones) and `D` deletes it, for every review.
- **Limits apply to every review.** `[review] time` and `turns` held only the
  reviews the assistant started; now they hold every review, yours included,
  given afresh each time a review is asked ([Review limits](#review-limits)).
- **Who a review reports to.** A review the assistant asked for reports to
  the assistant (not as its child); one you asked for reports to no one.
- **One gate for every review agent** (now only under `[review] read_only =
  true`): read-only plete, the worker deny rules (no push, merge, approval or
  PR comment), and `plete report` only when a task asked for the review
  ([The review agent](#the-review-agent)).
- **`plete task send` and `plete task restart` reach a review's agent**, for you
  and for the task that asked for the review; nobody else may.

v0.13.0: reviews leave the tasks table (#99, #102, #103).

**Upgrading to v0.13.0:** the index moves to **schema v9** the first time any
v0.13 command opens it (from v7, two steps run one after the other: v8 moves
reviews out of the tasks, v9 puts a review's `[review] command` job on its
row), and v0.12 and older refuse the index after that, so upgrade every plete
you run at once, the one `plete watch` runs included. Before anything changes,
the index is copied to `$PLETE_HOME/backups/index-v7-<unix time>.db`
(`~/.plete/backups/` by default; a second copy the same second gets `-2`), and
the migration is refused if the copy cannot be made. The copy
is a whole index of the old schema: it is what an older plete opens, if you go
back.

- Each review task becomes a review, keeping its slug (so its tmux session
  `plete-<slug>`, its hooks and its `$PLETE_TASK_ID` carry on), its worktree,
  its session, its limits and use, its place in a `max_live` queue, and its
  archived or active state. A review under the assistant becomes one the
  assistant asked for.
- **Reports of a kept review are kept**: its `done`, `blocked` and other
  reports to the assistant stay in `plete report ls`. Only those of review
  tasks that were superseded or dropped go, and any that were sent to a
  review task.
- **Only one review per pull request survives.** Where several review tasks
  were for one PR, the newest active one is kept (the newest, when all are
  archived). The others' worktrees are archived the
  way `plete task archive` does it, into `refs/plete/head/<old-task-id>/…` and
  `refs/plete/stash/<old-task-id>/…` in the repository's trunk (the old task id
  is in the log), or, when one holds ignored files that are not build caches (a
  `.env`, local config), left in place on disk untouched. Their task
  directories stay on disk; plete deletes nothing. A review task with no PR
  recorded gets no review, and its worktrees are handled the same way.
- Archiving those worktrees happens at the first command you run from your
  own terminal after the upgrade (not from a hook or an agent's shell), and
  says so on stderr in one line. What it did, a line each, is in
  `$PLETE_HOME/logs/migrate-v8.log`; a worktree it could not archive then is
  tried again at the next command, up to three times, then left in place.
- **Review jobs an older `plete review` left under `~/.plete/reviews`
  (`<host>/<owner>/<repo>/<number>.json`, the state of a `[review] command`
  run) become reviews**, at the first commands you run after the upgrade
  (in a task's shell too, not from hooks or plete's own background commands),
  and are no longer shown read-only in the reviews tab. Each job
  whose pull request has no review gets one: **archived** when the job
  finished or was lost (its process is gone), **active** only while the job
  still runs, and then archived like any review once its PR is merged or
  closed. It has no worktree: the one the job ran in is never touched. A PR
  that already has a review keeps it, and gets the file's job only if it has
  none. A job that is not running is stored as ended, so nothing can run it
  again. These reviews can be brought back, archived and deleted like any
  other. **The files are left where they are, untouched; plete deletes none of
  them.** Each file is looked at once: its outcome is recorded in the index,
  so a review you delete later is not made again from its file. A file that
  cannot be read is left and logged; one whose review cannot be made is tried
  up to three times, then left. Each file's outcome is a line of
  `$PLETE_HOME/logs/migrate-v9.log` (adopted, put on a review, skipped, or
  left), and a one-line summary goes to stderr only by a run that adopted or
  gave up on something. A job still running during the upgrade is adopted as
  active, but an older runner records its end in the old file, which is not
  read again: its row shows "stopped without finishing" once the process
  exits. Archiving or deleting such a review warns that its job keeps
  running; plete did not start it, so it does not stop it.
- The `<task>/.plete/review.json` and `brought-back` files are folded into the
  review and no longer read.
- In the reviews tab, `⏎` opens the review's session and `R` reruns it; `w`,
  `p`, `S`, `n` and `o` do nothing (a review has one worktree and one PR),
  and a review is no longer "paused by hand" or
  "stopped" from a tree: it is paused only at its caps. `plete manager stop
  --all` still ends the agents (and legacy jobs) of the reviews the
  assistant asked for, and drops them from the `max_live` queue.

After upgrading:

1. **Upgrade every plete at once**, including the one `plete watch` runs (on
   macOS, `brew upgrade plete` updates the `/opt/homebrew/bin/plete` launchd
   runs): an older one refuses the index once it is at v9.
2. **Run any plete command from your own terminal**, `plete ls` say, so the
   migration and both post-steps run there and print their one-line
   summaries.
3. **Read `$PLETE_HOME/logs/migrate-v8.log` and `migrate-v9.log`** for what
   moved, what was archived and what was left in place; the index as it was
   is in `$PLETE_HOME/backups/`.
4. No config change and nothing to regenerate.

## What's new in v0.12

Reviews become agents: `plete review` hands the PR to the review task's own
agent, working in its tmux pane, with limits of its own and a tab of its own
in the tasks list.

- **The review agent**: `plete review <pr>` starts the review task's agent
  (your harness, Claude Code) in the task's tmux pane with a first prompt,
  `[review] prompt`, instead of a headless background job. `⏎` on the task,
  or `plete task open review-<repo>-<number>`, shows it at work, and you can
  talk to it there. One review is one task, one worktree and one session:
  a new head commit or `--rerun` sends the prompt again into that session,
  and the same commit is not asked twice ([The review
  agent](#the-review-agent)).
- **Review limits**: `[review] max_live`, `time` and `turns`, apart from
  `[managers]`. Review agents no longer take `[managers] max_live` slots or
  spend a manager's budget ([Review limits](#review-limits)).
- **The reviews tab**: a new tab in the tasks list, after agents, shows every review
  with its session's status, the PR's state on GitHub and where its review
  stands; `⏎` opens a menu to view the diff (`v`) or open the review's
  session (`s`) ([The reviews tab](#the-reviews-tab)).
- **A subagent finishing late no longer leaves an agent busy**: a subagent
  or background agent ending after its session's turn used to mark the
  idle session running again, so messages to it waited, queued as busy,
  until its next turn.
- **The tasks screen no longer grows while you are away**: its pollers
  kept queueing updates while you were attached to an agent or in the
  explorer, about 3 GB over a day; they now hold off once 256 are waiting.
- **No tmux call waits forever**: every tmux call but `attach` is given up
  on after 20 seconds.

**Upgrading to v0.12.0:** the index stays at schema v6, so there is no
migration and v0.11.0 still opens it. The one new piece of state is a small
file per review task, `<task>/.plete/review.json`, recording the last head
its agent was asked to review. Review jobs recorded under `~/.plete/reviews`
by an older `plete review` still load, show in the tasks list and the new
reviews tab, and their sessions are picked up as before.

- **`plete review` now starts an agent even with no `[review]` config.**
  Before, with no `[review] command`, it only checked the PR out and opened
  the viewer; pass `--no-agent` (or `--no-command`) for that.
- **`[review] command` is deprecated.** It still works: set, it runs
  headless in place of the review agent, as before, and `plete review` warns.
  Once a review's agent has been asked, the command is no longer run for
  that review (`plete review` says so) and the agent is asked instead.
  Remove the command to switch to the agent.
- **New keys in `[review]`**, all optional:

  ```toml
  [review]
  prompt = "…"    # placeholders {pr}, {url}, {worktree}; the default asks the
                  # agent to review PR {pr} in its worktree, and not to push,
                  # merge, approve or comment unless asked
  max_live = 2    # review agents running at once, yours included
  time = "1h"     # busy time each review in the tree may take
  turns = 20      # turns each review in the tree may take
  ```

  These are checked when used, with a `[review] <key>` message, and the
  rest of config.toml still loads: `max_live = 0` refuses starting any
  review; `turns = 0`, `time = "0m"` or a `time` that is not a time refuses
  asking a review in the tree. v0.11.0 ignores these keys.
- **Reviews have their own limits now.** They no longer use `[managers]
  max_live` slots or manager budgets: a review below a manager spends
  nothing of its budget. At most 2 review agents run at once, **including
  your own `plete review`**; a third waits until one ends. To keep the old
  behaviour of no review cap, raise `[review] max_live`. `plete task open`
  from your terminal still starts one past the cap, with a warning.
- **Time and turn caps apply to reviews in the tree** (the ones the
  assistant starts; a review task already made at the top level stays
  there, uncapped): each review asked gets `[review] time` and `turns`
  afresh, is warned at 80% and paused at 100%. A review task's budget is
  `[review]`'s: `--budget` on one is refused, and one set with `plete
  manager budget` is replaced at its next review. **Your own top-level
  `plete review` is held by `[review] max_live` only**: like any top-level
  task it has no budget, so `time` and `turns` never pause it. A task with
  a parent may not run `plete review`.
- **Queue messages name the cap that held a start**, e.g. `waits on
  [review] max_live (2/2 review agents live)` or `queued on [managers]
  max_live, 1/1 live` (a `status: queued` report body). Scripts matching
  the old `queued, n/m live` need updating. The tasks list's header still
  counts review agents in its `live n/max`, against `[managers] max_live`.
- **In the tasks list, `⇥` now cycles active → agents → reviews →
  archived** (`⇧⇥` back): reaching archived from active takes three presses.
- A session left marked running by a late subagent before this release
  clears at its next turn's end; nothing repairs its status file sooner.
- The assistant's and managers' `AGENTS.md` and skills are unchanged by
  this release; nothing needs regenerating.

v0.12.1: the active tab becomes a tree ([The tasks list](#the-tasks-list)).

- **Walk the tree**: the active tab opens on the managers and tasks
  directly under the assistant (and any with no parent, or whose parent is
  no longer active). `⏎` or `→` on a manager, even an empty one, or on a
  task with tasks under it, goes into it; `←` or `⌫` backs up a level, the
  cursor on the one you left, as in the explorer.
- **A breadcrumb** over the list says where you are (`assistant › backend
  › …`), eliding the middle to `…` when it is too wide.
- **Two-line rows**: a `manager` or `task` tag, the name, status,
  worktrees, size and age; under the name, dimmed, the running agent's
  latest prompt, else its last report. The archived tab stays a flat list
  but uses the same rows.
- **Managers roll up their subtree**: a manager (or any task with tasks
  under it) shows the most urgent state of its own and everything below it,
  with how many below are so, as in the agents tab (needs you over running
  over idle), e.g. `● running (1)` while its own chat is idle.
- **The filter searches every level**: each match shows its path under its
  name. Once the filter is set with `⏎`, `⏎` or `→` on a manager match goes
  into it and drops the filter, and `←` or `⌫` drops the filter, the cursor
  on the match, on its level.
- **`ctrl-a` opens the agent under the cursor** in the active tab, the
  explorer's agent key: a manager's own agent, now that `⏎` goes into it.

**Upgrading to v0.12.1:** no schema change (stays v6; v0.12.0 and v0.11.0
still open the index), no config change, nothing to regenerate.

- **`⏎` on a manager, or on a task with tasks under it, now goes into it**
  instead of attaching to its agent; use `ctrl-a` for that. `⏎` on any
  other task still attaches to its agent.
- **Tasks under a manager are no longer listed at the top level**: go into
  the manager, or type `/` to find one at any level.
- The ` ↳ parent` marker and the `(manager)` suffix are gone; the tag and
  the breadcrumb say the same.
- The `manager` (orange) and `task` (periwinkle) tag colours need a
  256-colour terminal.

v0.12.2: reviews keep to the reviews tab ([The reviews
tab](#the-reviews-tab)).

- **Archived reviews leave the main list**: the reviews tab lists the
  active reviews (and any review job with no task); `A` switches it to the
  archived reviews (`▪ archived`) and back.
- **Merged or closed PRs archive their review**: each `plete watch --once`
  poll, and the reviews tab, while it is shown, when it hears from GitHub,
  archives a review whose PR is merged or closed, as `a` does: agent
  ended, worktree removed, uncommitted work kept for when it is brought
  back. Never while its agent
  is mid-turn; and, since archiving deletes ignored files, only when those
  are build caches (`target/`, `node_modules/`, `.venv/` and the like). A
  review holding a `.env` or other local file is left for you, and the
  watch log or status line says why. A review you bring back after its PR
  was done stays until you archive it.
- **A size column** in the reviews tab, and **the repository and the PR
  number in columns of their own** (`api` · `#131`, no longer `api#131`).
- **Reviews show in the reviews tab alone**: never in the active or
  archived tabs or their counts, the filter's results, the agents tab (nor
  its roll-ups), or `plete task ls` (with or without `--archived`). The
  reviews count is of active reviews. Selecting a review from elsewhere
  opens the reviews tab on it.

**Upgrading to v0.12.2:** plete migrates the index to schema v7 the first
time it runs, and an older plete refuses it after that (copy
`$PLETE_HOME/index.db` first if you may go back). The migration only marks
as reviews the tasks that hold a PR checkout (only a review makes one) but
were recorded as plain tasks; nothing else changes. No config change,
nothing to regenerate.

- **Reviews are gone from the active, archived and agents tabs and from
  `plete task ls`**: find them in the reviews tab (`A` for archived ones).
  A manager with only reviews under it can no longer be gone into.
- **Reviews of PRs already merged or closed are archived at the next
  `plete watch --once` or reviews-tab refresh** once their agent is idle,
  so expect a batch of them to go the first time. Keep one by bringing it
  back (`a` in the archived reviews).
- `plete watch --once` now asks GitHub about each active review's PR on
  every poll, one `gh` call each.

v0.12.3: `⏎` on a manager opens its agent, and the assistant's line says
less ([The tasks list](#the-tasks-list)).

- **`⏎` on a manager opens its agent** in the active tab, as `ctrl-a` does;
  `→` goes into it, `←` or `⌫` back out. With a filter set, `→` on a
  manager among the matches goes into it. `⏎` on a task is unchanged (one
  with tasks under it is still gone into).
- **The assistant's line shows how many sessions it has and the active
  one**, the session `c` opens, with what it is doing. The running
  sessions, the inbox and todo counts and the key hints are gone from it
  (`i`, `t` and `C` still open them); a red `N unanchored` follows only
  while any of its windows were not started by plete.
- **Dim text stays readable on the selected row**: a task's snippet, and
  the dim cells of the agents, reviews, explorer and session-picker rows,
  turn light grey under the highlight instead of vanishing into it.

**Upgrading to v0.12.3:** no schema change (stays v7), no config change,
nothing to regenerate.

- **`⏎` on a manager no longer goes into it**: use `→`.

v0.12.4: a projects tab, and `A` in place of the archived tab
([The tasks list](#the-tasks-list), [The projects tab](#the-projects-tab)).

- **The projects tab**, after reviews (`⇥` cycles active → agents →
  reviews → projects), lists each repository that an active task or manager
  has a worktree of. Tasks with no worktree are listed under `(no repo)`.
  `→` goes into a project, showing its managers and tasks with the active
  tab's tree keys: `→`/`←`/`⌫` move in and out, `⏎` opens, and `e w p v a D S n`
  work on the selected task. `A` shows the projects with only archived tasks.
- **The archived tab is gone.** `A` in the tasks list switches between
  active and archived tasks, as it already did in the reviews tab. `a`
  unarchives and `D` deletes there. A hint for `A` sits at the bottom of the
  tasks, reviews and projects lists, and the first tab reads `archived N`
  while the archived tasks are shown.
- **A project column** in the tasks list, from about 120 columns, shows the
  repository of the task's first worktree, `+N` for others, or `(no repo)`.
  It is the first column dropped on narrower terminals.

**Upgrading to v0.12.4:** no schema change (stays v7), no config change,
nothing to regenerate.

- **The archived tab is gone**: press `A` in the tasks list instead of
  `⇥`-ing to it.

v0.12.5: projects are plete's own projects again, managers can start from
one, and agents started by `plete watch` are anchored
([Projects](#projects), [The projects tab](#the-projects-tab)).

- **The projects tab groups by plete project** (the one a task was started
  from with `--project`), not by repository. A manager is listed under its own
  project and under each project an active task below it was started from.
  Tasks with no project are left out. `A` shows the other projects: those
  with only archived tasks, and those with no tasks at all.
- **The project column shows the task's project**, or nothing when it has
  none, instead of the repository.
- **`plete manager new --project <name>`** stores the project on the manager,
  copies its skills, and copies its AGENTS.md in as `PROJECT.md`, linked from
  the manager's own AGENTS.md. Tasks and managers made under it default to
  its project. An explicit `--project` names another. The agents tab's `n`
  form preselects the parent's project. Managers get no worktrees of the
  project's repositories and none of its `[agent] args`.
- **Agents that `plete watch` starts are anchored.** From launchd or systemd,
  with no UTF-8 locale, tmux garbled the ids plete reads back. The window
  started, but plete never recorded it, so it showed as unanchored and its
  plete commands were refused. Every tmux call now passes `-u`.

**Upgrading to v0.12.5:** no schema change (stays v7), no config change,
nothing to regenerate.

- **Upgrade the binary the watch job runs.** On macOS that is
  `brew upgrade plete`, which updates the `/opt/homebrew/bin/plete` that
  launchd runs.
- **Then `plete task restart <task>` each unanchored window**, the
  assistant's included (`plete task restart assistant`). This keeps the
  conversation. Windows that were already unanchored stay that way until
  restarted.

## What's new in v0.11

The wake channel: phase 2a of [hierarchical
agents](docs/design/agent-hierarchy.md). Messages reach an agent while it
works, or wake it when idle, instead of waiting for its turn to end.

- **The wake channel** (Claude Code): each agent session starts a
  background watcher, `plete inbox watch`, from its own session-start hook.
  It hands the agent what is queued for it through Claude Code's messaging
  socket as soon as it is queued: an idle agent wakes, a busy one gets it
  at its next tool call, one waiting on a prompt gets it once the prompt
  is answered. Such messages arrive from another session, which Claude
  Code tells the agent cannot approve anything ([Messaging an
  agent](#messaging-an-agent)).
- **Routing by sender**: only what you send yourself, with `plete task
  send` from your own terminal, to an idle agent is still typed in as your
  turn (unless its input box holds unsent text; then it goes through the
  channel, and the CLI says so). Messages from the assistant and managers,
  reports, answers, escalations, watch events and briefs go through the
  channel. If Claude Code refuses or drops a message, plete falls back to
  the queue and typing for that session.
- **`[harness] wake = false`** turns the channel off, from each agent's
  next start ([The coding agent's harness](#the-coding-agents-harness)).
- **A question stays open through progress**: a `question` or `blocked`
  report stays open until it is answered or the task reports done,
  blocked or another question; a `progress` report no longer closes it
  ([Reporting to the parent](#reporting-to-the-parent)).

**Upgrading to v0.11.0:** the index stays at schema v6, so there is no
migration and v0.10.0 still opens it. The one new config key is
`[harness] wake` (default true), which v0.10.0 refuses, so leave it out of
config.toml until every plete you run is v0.11.

- Running agents keep working, with messages delivered as before. An
  agent gets its watcher hook at its next start: restart each once it is
  idle with `plete task restart <task>` and `plete task restart assistant`;
  both keep the conversation. An agent `plete task ls` marks `(unanchored)`
  needs `plete task restart`, or `plete task adopt` from a terminal outside
  plete's tmux sessions, as before.
- The channel was built and checked on Claude Code 2.1.296, the harness's
  tested version. It needs the session's messaging socket
  (`CLAUDE_CODE_MESSAGING_SOCKET`); a session without one, such as
  `claude --bare`, gets no watcher and messages are queued and typed as
  before. A repo's `crossSessionInbound: "refuse"` makes plete fall back the
  same way, after about 20 seconds.
- A question a task asked and then followed with only `progress` reports
  is open again, and its parent holds it: `plete report ls` lists the ones
  you hold.
- The assistant's and managers' `AGENTS.md` and skills, and a task's own
  skill, changed only in how they word when a question closes; plete never
  rewrites them, and nothing needs regenerating for the wake channel. To
  get the new wording, delete the unedited files as for v0.10.

## What's new in v0.10

The agents pane, and questions answered up the tree: the third and fourth
phases of [hierarchical agents](docs/design/agent-hierarchy.md).

- **The agents tab** in the tasks list (`⇥` from *active*) shows the tree
  under the assistant, each node with the most urgent state in its subtree
  (needs you, needs input, blocked, budget, running, idle, done), its budget
  and notes, and a header counting live agents against `max_live` and what
  waits on you. `l`, `i` and `b` read a node's worklog, inbox and reports,
  and brief ([The agents tab](#the-agents-tab)).
- **Steering from the agents tab**: `p` / `P` pause and resume a node and
  everything below it, `x` stops it after a confirm, and `n` makes a task
  or manager under the assistant or a manager. These act as you, so they
  work only from your own terminal, not an agent's pane.
- **Questions go up the tree and get answered**: a `question` or `blocked`
  report stays open until it is answered or the task reports done, blocked
  or another question; `progress` does not close it. Its parent holds it
  and either answers it, `plete report answer <id> "…"`, or passes it up,
  `plete report escalate <id>`; `plete report ls` lists the ones you hold. One the assistant passes up is yours, with a desktop
  notification. The task that asked gets the answer as `<plete-answer>`,
  and each manager in between a copy ([Reporting to the
  parent](#reporting-to-the-parent)).
- **`a` in the agents tab** answers the open question at a node or nearest
  below it, those passed to you first; the needs-you counts include them.
- **`plete watch` rules can hand events to a manager**: `action =
  "manager:<slug>"` sends a rule's GitHub events to the active manager with
  that slug, else to the assistant ([Watching GitHub](#watching-github)).
- **`plete task delete <manager> --reparent`** deletes a manager alone and
  moves the tasks under it, with their own, to its parent, keeping what
  each may do; the parent is told and takes over the questions it held
  ([Archiving and deleting](#archiving-and-deleting)).

**Upgrading to v0.10.0:** the index stays at schema v6, so there is no
migration and v0.9.0 still opens it. There are no new config keys; the one
new config value is a rule's `action = "manager:<slug>"`, which v0.9.0
refuses, so keep such rules out of config.toml until every plete you run is
v0.10.

- A task's last `question` or `blocked` report from before the upgrade, if
  it has not reported done, blocked or another question since, is now an
  open question its parent holds. `plete report ls` at your terminal lists
  them; answer each, or leave it until the task reports done, blocked or
  another question.
- plete never writes over a file in the assistant's or a manager's home, so
  they keep the `AGENTS.md` and skills they were first given, which do not
  know about `plete report answer`, `escalate` and `ls`, `<plete-answer>`, or
  watch events sent to a manager. If you have not edited them, delete
  `$PLETE_HOME/assistant/AGENTS.md`,
  `$PLETE_HOME/assistant/.claude/skills/plete-assistant/` and
  `$PLETE_HOME/assistant/.claude/skills/plete-managers/`, and in each
  manager's home (`$PLETE_HOME/tasks/<slug>/`) `AGENTS.md` and
  `.claude/skills/plete-manager/`; the next
  start writes the current ones. A task's own skill is unchanged.
- Running agents keep working. To give them the new files, restart each
  once it is idle with `plete task restart <task>` and `plete task restart
  assistant`; both keep the conversation. An agent `plete task ls` marks
  `(unanchored)` needs `plete task restart`, or `plete task adopt` from a
  terminal outside plete's tmux sessions, as in v0.9.

## What's new in v0.9

Managers, the second phase of [hierarchical
agents](docs/design/agent-hierarchy.md).

- **`plete manager new`** makes a manager, an agent that takes an area of
  work, plans it and hands it to tasks (and managers) of its own under it,
  which report to it as tasks report to the assistant. It is a task
  started as the `planner` profile, and starts at once. `plete task new --parent <manager>`, `--allow` and `--budget` place
  and limit a task; `plete manager ls`, `show`, `grant` and `budget` read
  and steer the tree ([Reporting to the parent](#reporting-to-the-parent)).
- **Managers run locally in tmux, as you, unconfined**, as every task
  does. Their limits (what they may reach, what they are granted, their
  budgets and `max_live`) are
  cooperative: they stop honest mistakes, not an agent that sets out to get
  around plete. A confined placement may come later.
- **Budgets, pause and stop** for every task under the assistant: a budget
  of busy time and turns (no cost yet), `plete manager pause`, `resume` and
  `stop` on a task and everything below it, and `plete manager stop --all`,
  whose stops only you can undo.
- **`[managers] max_live` (default 8) now applies to the assistant's own
  tasks:** at most that many tasks under the assistant run at once, and a
  start past it is queued, with the parent told, until one ends. The
  assistant's ninth running task used to start; now it waits. Raise
  `max_live` to keep the old behaviour. Your own `plete task open` starts
  one anyway, with a warning.
- **Cloning into the store needs `repo.clone`:** `plete worktree add` and
  `plete task new --repo` naming a repository plete does not have clone it,
  for the assistant and a task with a parent, only when they hold
  `repo.clone`, as `plete clone` does. Add it to `[assistant] allow` if the
  assistant should keep cloning that way. A clone URL that would land
  outside the store is refused for everyone.
- `--recursive` (`-r`) on `plete task archive`, `unarchive` and `delete` takes
  a task and every task under it, with one confirm.
- `plete task restart <task>` ends a task's agent and resumes its latest
  session in a new one, keeping its conversation; refused while it is busy
  unless `--force`. `plete task restart assistant` does the same for the
  assistant's windows.
- `plete task adopt <task>` lets you vouch, at a terminal, for an agent an
  older plete started, so its plete commands work without a restart.
- `plete task ls` and the tasks list mark agents plete has no record of as
  unanchored, with the command that fixes it.
- **Reviews**: opening a review task resumes the review's session instead of
  starting a blank one, review tasks show as `review <repo>#<n>` in the
  tasks list and `plete task ls`, and `v` opens any task's pull request in
  the review viewer.

**Upgrading to v0.9.0:** the index stays at schema v6, so there is no
migration and v0.8.1 still opens it. `[managers]` is checked when it is
used, so a mistake there refuses work under the assistant, not plete.

- If the assistant should keep cloning repositories it does not have through
  `plete worktree add` or `plete task new --repo`, add `repo.clone` to
  `[assistant] allow`.
- If the assistant may run more than 8 tasks at once, raise `[managers]
  max_live`, or starts past it are queued.
- plete never writes over a file in the assistant's home, so the assistant
  keeps the `plete-assistant` skill it was first given. If you have not
  edited it, delete `$PLETE_HOME/assistant/.claude/skills/plete-assistant/`
  and the next start writes the current one, which knows about reports,
  reviews and managers. The new `plete-managers` skill is added on its own.
- Running agents keep working. To give them v0.9's agent settings and
  skills, restart each once it is idle with `plete task restart <task>` and
  `plete task restart assistant`; both keep the conversation. An agent `plete task ls` marks `(unanchored)`, started by a
  plete older than v0.8.1, needs `plete task restart`, or `plete task adopt`
  from a terminal outside plete's tmux sessions, before its `plete report`
  and `plete worktree add` work.

## What's new in v0.8

- **Harnesses**: the coding agent now runs behind a harness interface, so
  agents other than Claude Code can be supported. `harness` picks it
  (`claude-code` by default, or `generic`). plete detects the agent's
  folder-trust prompt, and with `auto_trust` on, answers it for you.
- **AGENTS.md**: projects and the assistant keep agent instructions in
  `AGENTS.md`, with a `CLAUDE.md` that imports it.
- **Projects form**: the new-project form picks repos, and the task and
  project pickers can add repos the store does not have yet.
- `plete pr merge` and the assistant's `pr.merge` capability merge a PR once
  it is ready.
- `plete task last` shows what a task's agent last said and how its turn
  ended.
- **tmux**: Shift+Enter reaches agents running in tmux, and
  `plete task send` pastes long messages whole, never onto a draft.

v0.8.1: the first steps toward [hierarchical agents](docs/design/agent-hierarchy.md).

- **Tasks report to the assistant that made them.** `plete report
  progress|done|blocked|question`, automatic status reports when a task
  waits on you, idles or ends, and a "Your tasks" section in the
  assistant's context. Tasks with a parent are gated to what their parent
  allows ([Reporting to the parent](#reporting-to-the-parent)).
- `plete task interrupt` ends an agent's current turn and keeps its session.
  The assistant and tasks under it are denied force-pushes, pushes to a
  default branch and PR merges.
- plete knows which agent is calling by the process it launched, not by
  `$PLETE_TASK_ID` alone. Claude Code's settings now go in a private file
  under `$PLETE_HOME/run/`.
- Deleting a task with children, or archiving one with active children, is
  refused.
- `auto_trust` waits for the trust prompt to redraw before pressing Enter.

**Upgrading to v0.8.1:** plete migrates the index to schema v6 the first
time it runs, and an older plete refuses it after that (copy
`$PLETE_HOME/index.db` first if you may go back). Agents started by an older
plete were never recorded, so their `plete report` and `plete worktree add` are
refused; `plete task ls` marks them `(unanchored)`. Bring each onto the new
plete without losing its conversation: `plete task restart <task>` once it is
idle (and `plete task restart assistant` for the assistant's windows), or,
to leave work in progress running, `plete task adopt <task>` (and `plete task
adopt assistant`) from a terminal outside plete's tmux sessions, then restart
it later for the new hooks.

## What's new in v0.7

plete is now built around **tasks**. This is a breaking release: run
`plete import` to bring existing repos, branches and worktrees across.

- **Tasks** (`plete`, `plete tasks`): a task is a folder that holds any number
  of worktrees from any repo, added as needed with `plete worktree add`. Each
  task's agent runs in tmux, and the tasks list shows its live status, size
  on disk, worktrees and PR history. Archiving a task frees its disk space
  and keeps its state; deleting it removes everything it owns.
- **Projects**: templates with repos, a CLAUDE.md and skills, applied when a
  task is created.
- **Store sync**: trunks live only in the store and stay current in the
  background. `plete sync` does the same on demand.
- **Review viewer**: a GitHub-dark diff viewer with syntax highlighting,
  inline comments, replies, reactions and verdicts. `plete review <pr>` now
  opens a review task.
- **Explorer commands**: type `:mv`, `:cp`, `:mkdir`, `:rm` or `:touch` into
  the filter.
- **Assistant** (`plete chat`): a global organiser with its own sessions,
  `plete todo`, and task steering with `plete task send`. It acts only within
  `[assistant] allow` and notifies you of what it did. `plete watch` routes
  GitHub events to it.
- **Removed**: `adopt`, `scan`, `checkout`, `sessions` and
  `exec --ephemeral`. `plete worktree` now works only inside a task.

v0.7.1: notifications never hold plete up. `terminal-notifier` waits until
macOS grants it permission, which stalled `plete notify`, the assistant's
actions and `plete watch`; plete now gives it two seconds and moves on.

v0.7.2: **Ctrl-Q** goes back to plete from a task's agent and leaves it
running (quitting Claude ends it). The tmux status line now says so.

## What's new in v0.6

- `plete prs [repo]` lists a repository's open pull requests — size, review
  status, and which ones want your review, are checked out, or have been
  reviewed in the background.
- `ctrl-o` in the explorer shows the same list; `⏎` checks a PR out and
  switches to it (without starting the review command).
- `plete review --repo` checks a PR out from outside its repository.

## What's new in v0.5

- `plete review <pr>` checks a pull request out into its own review task, opens
  the review viewer there, and can start a review command (Claude Code, say) in the
  background with a desktop notification when it finishes. See
  [Reviewing](#reviewing).
- The explorer shows `+added -removed` for every changed file and folder
  against the default branch, and `ctrl-f` opens the diff in `git difftool`.
- The worktree's pull request shows in the header (click to open it), and
  `ctrl-p` approves, comments or requests changes — submitting your pending
  review, inline comments and all, if you have one. Needs the `gh` CLI.

## What's new in v0.4

- The explorer filters as you type, completes with `⇥`, walks into a folder on
  `/`, and follows the mouse.
- **Its commands moved onto `ctrl`** to leave the letters free for typing:
  `ctrl-w` worktrees, `ctrl-s` sessions, `ctrl-a` agent, `ctrl-d` dotfiles,
  `ctrl-r` refresh, `ctrl-q` quit, `F1`/`ctrl-g` help. The vim-style
  `j`/`k`/`h`/`l` aliases are gone; the arrow keys they aliased still work.
- While the explorer is up it takes the mouse, so your terminal's own
  click-drag text selection is off for as long as it runs. Shift-drag selects
  as usual.

## What's new in v0.3

- `plete` with no arguments opens the file explorer (`plete explore`).
- `plete worktree [name]` creates a worktree from anywhere in a repo; a name
  publishes the branch to `origin`, no name gives you a detached checkout.
- `plete worktree rename [old] <new>` renames a worktree's branch, and turns a
  detached scratchpad into a named branch without disturbing your work.
- `plete worktree clean` and the explorer's worktree panel delete worktrees,
  showing uncommitted work and a diff counter against the default branch first.
- `plete sessions` lists the coding-agent sessions recorded for a worktree.
- The `init-shell` wrapper now follows a `cd` hand-off, so the explorer and
  `plete worktree` can leave your shell in the right directory.
- `plete exec --branch <name>` works (the flag was previously documented but
  never wired up).

## Configuration

On first run, `plete` creates `~/.plete/config.toml`:

```toml
scan_roots = ["~/Projects", "~/code"]   # where `plete import` looks by default
```

Two optional keys are not written by default; add them yourself to override:

```toml
editor = "vim"            # opened by ⏎ in the explorer; defaults to $VISUAL/$EDITOR
harness = "claude-code"   # the coding agent; see below
```

`editor` accepts arguments (`editor = "code --wait"`) and is overridden by
`PLETE_EDITOR`.

### The coding agent's harness

plete runs your coding agent through a *harness*: what it knows about that
agent, from how to start and resume its sessions to what its hooks report.
Claude Code (`claude-code`) is the default, and for now the only one;
`generic` runs any other command with none of that (no status, no resume, no
first prompt, no assistant, no deny rules, no interrupt, no wake channel).
Without deny rules, `[permissions] guards` and `[permissions.*] deny` do
nothing, and tasks with a parent are not stopped from running `gh pr comment`
or `gh pr review` (see the deny rules under the
assistant's permissions below, and
[docs/harnesses.md](docs/harnesses.md#deny-rules)), and `plete task
interrupt` refuses.

```toml
harness = "claude-code"
```

or, to run something other than the harness's own binary, or to have plete
answer the folder-trust prompt:

```toml
[harness]
name = "claude-code"
command = "/opt/bin/claude --model opus"   # program and arguments (default: claude)
auto_trust = true                          # default: false
auto_trust_reviews = false                 # default: false
wake = true                                # default: true
wake_repair = "auto"                       # default: "auto"; "off" for no repairs
```

The command is taken from `$PLETE_AGENT` first, then `[harness] command`, then
the older `agent = "…"` key, which keeps working; without a `name`, the
harness is told by the program (`claude` is Claude Code, anything else
`generic`).

plete supports each harness's latest version only. The first time a run of
plete starts an agent, it checks `<command> --version` against the version
plete was last tested with (Claude Code 2.1.296) and warns, without
refusing, when yours is older. `PLETE_HARNESS_VERSION_CHECK=0` skips the
check.

**`auto_trust`** has plete accept Claude Code's "Is this a project you created
or one you trust?" for task directories under `~/.plete/tasks`, so a new task
starts straight into its brief. It selects "Yes, I trust this folder", checks
that it shows selected, and only then presses Enter (Enter on the default
"No, exit" would quit). Trusting a folder lets Claude Code act on what is in
it: its `.claude/settings.json` hooks and `.mcp.json` servers run. In your own
tasks that is your own code; in a **review** it is someone else's PR
branch, so reviews are left to you unless `auto_trust_reviews` is on as
well. Some per-folder settings, such as `.claude/settings.local.json` and
`.mcp.json`, reportedly need the exact folder trusted, not just a parent.
The assistant's session is never answered for.

**`wake`** gives each agent its wake channel ([Messaging an
agent](#messaging-an-agent)): a background `plete inbox watch` started by
its session-start hook. `wake = false` installs none, from each agent's
next start (`plete task restart` one that is running), and messages are
queued and typed in as without one.

To add a harness, see [docs/harnesses.md](docs/harnesses.md).

### Models

```toml
[models]
assistant = "opus"
manager = "sonnet"   # planner tasks, unless their profile sets a model
task = "sonnet"
review = "sonnet"
```

Each is passed to that kind of agent as `--model <name>` at launch, after
the command and any project `[agent] args`, unless those already name a
model (`--model x` or `--model=x`), which wins. Unset, the agent's own
default applies. A running agent gets a new model when it restarts.

### Pull requests from tasks

```toml
[tasks]
pr = "draft"    # "auto" | "draft" | "ask" (default "draft")
```

What a work task does once its work is pushed:

- **`auto`**: opens a ready pull request once its checks pass locally.
- **`draft`**: opens it as a draft (`gh pr create --draft`), and marks it
  ready only when its parent or you ask.
- **`ask`**: opens none. A task with a parent asks it with `plete report
  question`; a top-level task asks you at its pane.

The most specific setting wins: `plete task new --pr <mode>`, then the
project's `[tasks] pr` in its `project.toml`, then the global one. The
task is told the mode in one line as each session starts. On Claude Code
its settings also allow `gh pr create` under `auto` and `draft`, deny `gh
pr ready` under `draft`, and deny `gh pr create` under `ask`. A planner
passes `--pr` on to its tasks when its brief says how PRs should be
opened.

### Quiet messages for the assistant and parent tasks

```toml
[messages]
render = { assistant = "quiet", managers = "quiet" }   # each "quiet" or "full"; default "quiet"
digest_mins = 15                                      # default: 15
reask_mins = 15                                       # default: 15; 0 never
escalate_mins = 60                                    # default: 60; 0 never
```

What is queued for the assistant, and for every planner task, is posted by class, from the kind of each
item, never from who sent it. A one-line header comes first
(`plete: 1 question, 2 updates (plete show <ref> for any)`), then:

- **full**: `question` and `blocked` reports, answers, and anything plete has
  no kind for (your own words) in their whole fenced text;
- **line**: a `done` report, an agent's `plete task send` to the assistant and
  a `plete watch` batch, one line each with the start of its text and a reference;
- **digest**: `progress` and `status` reports, and a note that plete resumed a
  session to repair its wake channel, one line per task. A queue of nothing
  else is held for `digest_mins`; a full or line item sends it with it.

The nonce stays last, and a Stop's 2 KB cap applies to the rendered post.
Other tasks always get the full text, as does the assistant with
`assistant = "full"` and every planner task with `managers = "full"` (one key for
all of them). What a task's parent or you send it stays whole. Typing into
an idle pane stays full text.

No question is lost: `plete watch` looks at each open ask (a `question` or
`blocked` report not answered, and its task's latest) on every poll. After
`reask_mins` from when it was asked, it posts the ask again, whole, to the
task holding it then, once
(one the assistant holds, or has passed to you, is not: you were told when
it reached the assistant). After `escalate_mins` it notifies you, once,
whoever holds it, with the ask's id. The quiet flag does not hold that back;
`[notify] events = false` does, and `[[notify.rules]]` filter it by the ask's kind
(`question` or `blocked`) as any other. Asks from before an upgrade to this
count as done both ways.

`plete show r123` prints report 123 and `plete show m45` a message, whole;
`m` messages are kept 30 days in the task's `.plete/delivered.jsonl`. It only
reads, and shows you what you reach: everything for you and the assistant, and
for a task with a parent only the reports and messages of itself and the tasks
below it. A line in a task's inbox that cannot be read is moved to
`.plete/inbox.rejected.jsonl` rather than dropped, and the task's parent gets
a `status` report about it (the assistant's log says so).

### The assistant off the push path

```toml
[assistant]
push = false   # the default; true pushes into its sessions, as before
```

Nothing plete's agents or events address to the assistant is pushed into its
sessions: not reports of any kind, not an agent's `plete task send
assistant`, not `plete watch` events a rule hands to it, not answers or asks
passed up to it. Each is kept in the assistant's `.plete/delivered.jsonl`
under an `m` reference (a report keeps its `r` one too), and no session is
started for it. What you type into its chat, and your own `plete task send
assistant` at your terminal, reach it as ever.

When you next prompt the assistant, its UserPromptSubmit hook adds one line
the model sees and your screen does not, only when something is new:
`plete: 3 new reports (1 question, 2 done), 1 message, 2 watch events since
your last `plete brief`; run `plete brief` for details`. It never starts a
turn. `plete brief` prints what came since your last one (kind, sender, the
start of its text and its reference, for `plete show`), then the open asks
you hold, and moves your cursor past what it printed; `plete brief --all`
prints everything kept, the last 30 days, and moves nothing. Each assistant
session has its own cursor (a new one starts from the furthest any other has
read), and you have one at your terminal. Only the assistant and you may run
it.

What needs you still reaches you, by notification ([`[notify]
events`](#notifications)): a question or a block from a task directly under
the assistant, or one you started, the moment it is asked; an ask passed up
to the assistant, or moved onto it by `plete task delete --reparent`;
anything stuck; and every ask still open after `escalate_mins`. Off the push
path, a task directly under the assistant that waits on a prompt only you
can answer tells you too (kind `waiting`, held back by the quiet flag as an
ask is), and so does a `plete watch` event a rule hands to the assistant, as
one did before when no session of the assistant's could take it.

### Letting a task interrupt the assistant

The inbox stays the default. A task you choose may push a
message straight into the assistant's session instead, when it holds
`assistant.interrupt` and asks for it per message:

```bash
plete report blocked --interrupt "the deploy is down; I need a decision"
plete task send assistant --interrupt "…"   # the same, as a message
```

`assistant.interrupt` is never in a default grant: give it by name, like
any capability, and list it in `[assistant] allow` first, as each list
above a task cuts its grant:

```bash
plete task new fix-x --allow worktree.add,assistant.interrupt
plete task grant backend task.create,worktree.add,assistant.interrupt
```

It can also go in `[tasks] default_allow`, if you
want every new task to have it. A task can pass it down only if it holds
it.

An interrupt goes through the wake channel of the assistant's session. At an
idle prompt it is posted at once. During a turn it is handed over when that
turn ends; it never cuts the turn short, because only you interrupt the
assistant. With no session running, it is kept for `plete brief` like
anything else, and no session is started for it. It is fenced like any report or message,
marked `interrupt="true"`, and still `untrusted="true"`. A report's
`--interrupt` counts only for a report to the assistant; a task with tasks under it gets its
reports pushed already.

Each use is written to the sender's `actions.log`, or to the assistant's
for a top-level task or your terminal, which are not gated. Refusals are
logged too. Without the capability, the command fails saying why and not
to send it again: the report has gone as any report does, and the message
has been kept for `plete brief`, whatever `[assistant] push` says.

A `[review]` section sets the review agent's first prompt and its limits —
see [The review agent](#the-review-agent) and [Review limits](#review-limits).

### Notifications

`plete notify "<title>" [--body B] [--url U]` notifies you, as plete itself
does when a review is ready, a question reaches you, an agent waits on a
startup prompt, the assistant acts, or `plete watch` has events for you.

Each notification is queued, owner-only, in `$PLETE_HOME/run/notify/outbox.jsonl`.
`plete notify serve` sends what is queued as it comes; `plete notify install`
keeps it running (a launchd agent, `dev.plete.notify`, on macOS; a systemd user
unit, `plete-notify.service`, elsewhere) and `plete notify uninstall` removes it.
Nothing installs it but that command. Without it, the process that queued a
notification sends it itself through every backend that needs no token, so
`desktop` and `command` work as they always have; a backend that needs a
token (`slack`, and `ntfy`, whose token is optional) waits for the sender,
and `plete task ls` and the tasks screen say so. A send through such a
backend that fails (Slack or ntfy refuses it, or cannot be reached) stays in the outbox and is tried again after 30
seconds, then twice as long after each failure, up to an hour, and is
dropped after 30 tries (about a day); the sender logs why. When Slack or
ntfy cannot be reached, is rate limiting, or refuses the token (or the
Slack user), what else waits for it in
that round waits as long, untried, rather than each failing in turn.

```toml
[notify]
via = ["desktop"]   # the default; [] sends nothing
command = "/usr/local/bin/page-me"   # for via = ["command"]
max_per_hour = 6    # the default; the rest of the hour folds into one "N more"; 0 never folds
events = true       # the default; plete's own question, blocked, done and stuck notifications
stuck_blocked_mins = 30   # the default; a block open this long is stuck
stuck_ci_failures = 2     # the default; failed CI runs in a row on a PR that are stuck

[[notify.rules]]    # the first that matches decides; none matching, it is sent
kind = ["review"]   # question, blocked, review, startup-prompt, action, grant, message, a GitHub event's kind…
level = ["review"]  # assistant, task or review
task = []           # task slugs
action = "ignore"   # or "notify"

[notify.emoji]      # optional: the emoji shown for a kind; "" shows none
question = "🤔"     # question, signoff, done, blocked, stuck, review, ci, mention, release, budget, other
```

Every backend shows a notification the same way: an emoji and a short title
(`❓ question from fix-login`, `✅ fix-login done`, `🚧 fix-login blocked`,
`👀 review needs you`, `🔴 CI failing on #7`, `💬 mention`, `🚀 released`,
`🧾 fix-login budget paused`; `🔔` and the old title for anything else), one
line of detail (the first line of the body, cut to 140 characters), and a link:
the PR, else the `plete://` link, else the `plete show` command. Slack's
preview text reads `❓ question from fix-login: ship it now?`, with the long
detail in the message; ntfy's body is the line and the link. A key in
`[notify.emoji]` that names no kind is a config error.

- `desktop`: `terminal-notifier` on macOS when it is installed (a click opens
  the link), else Notification Center via `osascript`, and `notify-send`
  elsewhere.
- `command`: `[notify] command`, run directly, with the notification in
  `PLETE_NOTIFY_TITLE`, `PLETE_NOTIFY_SUBTITLE`, `PLETE_NOTIFY_BODY` and
  `PLETE_NOTIFY_URL`, and the kind's emoji in `PLETE_NOTIFY_EMOJI`. `PLETE_NOTIFY_CMD`, in the environment of the process that
  sends, runs a command the same way in place of `desktop`.
- `slack`: a direct message from your own Slack app (below).
- `ntfy`: a push to an [ntfy](https://ntfy.sh) topic, for the ntfy app on
  your phone or desktop (below).

**Who is told.** plete pushes only what needs you:

- A task's question, blocked, sign-off (`plete report question --signoff`),
  permission prompt and done tell you when the task's `notify` is on: set with
  `plete task new --notify` or `plete task notify <task> on|off` (`--quiet`
  and `plete task quiet` still mean off; `--for-user` implies on). It is on by
  default for a task you started at your own terminal, and turns on when you
  type into a task or `plete task send` to it at your terminal, unless you set
  it off. A task directly under the assistant no longer tells you for being
  there.
- An ask escalated to you, and anything stuck, always tell you.
- A review tells you when it is ready or has failed, not when it starts or
  queues. (plete has no risk or auto-approve signal for reviews yet.)
- GitHub events never tell you by default, as GitHub does: with no matching
  `[[assistant.rules]]` rule they go to the assistant, kept for `plete brief`.
  `action = "notify"` on a rule pushes them; `action = "ignore"` drops them.
  Stuck CI on a PR a task owns still tells you.
- `[[notify.rules]]` with `action = "notify"` push what the above would hold
  back; `action = "ignore"` drops what it would push.
- Whatever was not pushed is appended to `$PLETE_HOME/run/notify/suppressed.jsonl`
  and `plete brief` lists it once under "not pushed to the user", with the
  reason and link.

#### Slack

Notifications come as a direct message from a Slack app of your own: a
header ("Question #41 from task x"), the text, the task, kind, CI status
(as `plete watch` last saw it) and age, buttons for the PR and its checks,
and the command that acts on it (`plete report answer 41 "…"`). Only the
sender sends them, with a bot token it reads from the OS keyring (the
Keychain on macOS, the Secret Service elsewhere); agents only queue, and
plete reads no token in a process it takes for an agent's.

1. `plete notify slack-manifest` prints the app's manifest: a bot with the
   `chat:write` and `im:write` scopes, no events, no Socket Mode. At
   <https://api.slack.com/apps>, choose **Create New App**, **From a
   manifest**, pick your workspace and paste it.
2. **Install to Workspace**, then copy the **Bot User OAuth Token**
   (`xoxb-…`) from **OAuth & Permissions**.
3. In Slack, open your profile, then **⋮**, **Copy member ID** (`U…`).
4. At your own terminal (not a plete pane), `plete notify setup slack`: paste
   the token (it is not echoed, and goes into the keyring, not a file), then
   your member id, which it writes as `[notify.slack] user` in config.toml
   unless that table is there already.
5. Add `"slack"` to `[notify] via`, e.g. `via = ["desktop", "slack"]`.
6. `plete notify install`, so a sender runs (or restart it, if it does).
7. `plete notify test` queues a test notification and says whether the
   sender took it.

```toml
[notify]
via = ["desktop", "slack"]

[notify.slack]
user = "U012AB3CD"   # your Slack member id
```

A message also carries its `plete://` link, as a button, as a link and as a
`plete open plete://…` line; with `plete notify install-link`, a click opens
it. Whether Slack takes a `plete://` link is not known: if it refuses the
message for it, plete sends it again without the button and the link (the
`plete open` line stays) and leaves them out from then on. Check with
`plete notify test` after setup. A token Slack refuses, or none stored, is
logged once until a send goes through; run `plete notify setup slack` again.
Each message's channel and timestamp are kept in
`$PLETE_HOME/run/notify/slack-sent.jsonl`.

#### ntfy

Notifications are published to a topic on an ntfy server (`https://ntfy.sh`
unless you name your own), through its JSON API. The title is the header
("Question #41 from task x"); the message has the text, the task, kind, CI
status and age, the command that acts on it and a `plete open plete://…`
line. Questions and stuck work are sent at high priority, finished work at
ntfy's default and the rest at low. A click opens the PR when there is
one, else the `plete://` link; buttons open the PR, any other page it links
to, and the `plete://` link. If the server refuses a message for its
`plete://` link, plete sends it again without (the `plete open` line stays)
and leaves those links out from then on.

**Pick an unguessable topic, or use a token.** On ntfy.sh, and any server
that lets anyone in, a topic is public: whoever knows or guesses its name
can read every notification published to it (task names, questions, PR
links) and publish to it too. `plete notify setup ntfy` suggests a random
topic (`plete-` and 32 hex digits). For more, reserve the topic or run your
own server, and give plete an access token (`tk_…`).

1. At your own terminal (not a plete pane), `plete notify setup ntfy`: it asks
   for the server and topic, which it writes as `[notify.ntfy]` in
   config.toml unless that table is there already, then for an optional
   access token (not echoed; it goes into the OS keyring, not a file).
2. Subscribe to the topic in the ntfy app.
3. Add `"ntfy"` to `[notify] via`, e.g. `via = ["desktop", "ntfy"]`.
4. `plete notify install`, so a sender runs (or restart it, if it does).
5. `plete notify test`.

```toml
[notify]
via = ["desktop", "ntfy"]

[notify.ntfy]
server = "https://ntfy.sh"   # the default
topic = "plete-3f6c9b1e0a8d4c27b5e1f09d6a4c8e21"
```

Only the sender publishes to ntfy, even with no token: it alone may read
the keyring to know whether one is stored. Without a token, plete publishes
anonymously. A token the server refuses (or a protected topic with none
stored) is logged once until a send goes through; run `plete notify setup
ntfy` again.

A notification about the same thing for the same reason (a question's
`r41`, one run of a review) is sent once.

### Links

`plete open <url>` takes you to what a link names:

```
plete://task/<slug>      a task
plete://review/<slug>    a review
plete://review/<slug>/diff     a review's PR diff, in the review viewer
plete://review/<slug>/explore  a review's worktree, in the explorer
plete://report/<id>      a report (r123 works too): its task's inbox & reports
```

It sends a plete screen that is open there and brings it forward (switching
tmux to its pane, or detaching a `tmux attach` it is suspended under, and
raising the terminal on macOS); else switches the tmux client attached to
plete's sessions to the task's or review's session; else runs the screen in
the terminal it was run from; else starts a terminal to run it in. It acts on
your screen, so it is refused from an agent's pane. That check covers only
running `plete open` directly: once `install-link` has been run, anything that
can open a URL (`open plete://...`, a browser, a chat message) reaches
`plete open` through the handler. It only navigates: it never changes a task
or answers anything.

`plete notify install-link` makes the system open `plete://` links with it (a
small signed-ad-hoc app in `~/Library/Application Support/plete` on macOS, a
`.desktop` file and an `xdg-mime` default on Linux), so a notification, a
browser or Slack can open one; a browser asks once before the first. The handler holds the path of the plete
binary that ran `install-link`; run it again after moving or reinstalling
plete.
`plete notify uninstall-link` removes it. Nothing installs it by itself.

```toml
[notify]
terminal = "ghostty"   # which terminal `plete open` starts when no plete screen is open
```

`terminal` is `none` (never start one: `plete open` then only switches to a
screen that is open), a name plete knows, or a command that plete's command
line is appended to, such as `"wezterm start --"`. Names: on macOS `ghostty`
and `terminal` (Terminal.app); on Linux `ghostty`, `x-terminal-emulator`,
`gnome-terminal`, `konsole`, `kitty`, `alacritty`, `wezterm` and `xterm`.
Unset, macOS uses Ghostty when it is installed and Terminal.app if not, and
Linux the first of those it finds.

### The assistant's permissions

plete commands run by the assistant's agent may only do what `[assistant]
allow` lists; anything else fails with a message saying
what is missing. Reads (`plete ls`, `plete task ls`, `plete task last`, `plete prs`, …),
`plete notify`, `plete todo` and `plete brief` are always allowed; screens and shells (`plete`,
`plete explore`, `plete exec`, `plete chat`) need a person at a terminal.

```toml
[assistant]
allow = ["task.create", "task.send", "task.archive", "review.start", "worktree.add", "project.read"]
deny = []       # capabilities it never holds: `issue.create` is on by default; deny wins over allow
notify = true   # a notification for each action it takes
push = false    # keep what is sent to it for `plete brief` (the default)
```

The capabilities: `task.create`, `task.open`, `task.send`, `task.archive`,
`task.unarchive`, `task.delete`, `task.resync` (also `plete task project`), `worktree.add`, `worktree.rm`,
`review.start`, `project.read`, `project.create`, `project.delete`,
`project.write` (the project's shared docs), `repo.clone`, `repo.import`, `repo.sync`, `shell.install`, `watch.install`,
`pr.comment`, `pr.review`, `issue.create` (`plete task new --issue` with no number, and
`gh issue create`; held by the assistant without being listed, unless `[assistant] deny` names it, and
never in a default grant: a task gets it with `--allow issue.create` or `plete task grant`), `pr.merge` (`plete pr merge`), `task.grant`
(`plete task grant` and `budget`), `task.stop` (`plete task pause`, `resume` and `stop`),
`plete.read` (read every task, report, PR and project, not only those below
it; see [Standing agents](#standing-agents); given by name, never by default) and
`assistant.interrupt` (`--interrupt` on `plete report` and `plete task send
assistant`, for the tasks under the assistant; see [Letting a task
interrupt the assistant](#letting-a-task-interrupt-the-assistant)). Nothing else is
allowed until listed. The assistant's Claude settings
pre-approve exactly the matching `plete` commands, plus the `gh` commands of
`pr.comment` (`gh pr comment`, `gh issue comment`), `pr.review` (`gh pr
review`) and `issue.create` (`gh issue create`, `gh api *sub_issues*`), so allowed actions do not prompt. Every action it takes, and every one refused, is appended to
`~/.plete/assistant/actions.log`.

A task with a parent (one the assistant made, or one made with `--parent
assistant`; `--parent` also takes any task under the assistant by its exact name) is bounded by
the chain above it. It is granted every capability but `assistant.interrupt` when made, held ones
included (`[tasks] default_allow`, or what `--allow` names, narrows
that), and may use what its grant names only while every list above it,
ending at `[assistant] allow`, holds it too: a task can never do what the
assistant may not. Granting a held capability by name (`pr.merge`,
`pr.comment`, `pr.review`, `task.delete` and `[tasks] held`) is written to
`actions.log` and announced, whatever `[assistant] notify` says, unless you
grant it yourself. It reaches only itself: it acts only on itself and the
tasks below it, reads included, and `plete task ls` lists only those. The
reads that name no task (`plete ls`, `plete prs`, …) and `plete notify` are
free. `plete todo`, `plete brief`, review jobs and `project.read` (`plete
projects ls`) stay refused, whatever the assistant holds; the refusal
tells it to ask with `plete report`. A task made before this keeps the grant
it was made with: change it with `plete task grant`.

A task with tasks under it (a planner, say) is bounded the same way, by its own
grant (`--allow`, or `[tasks] default_allow`) cut by every list above it,
but it reaches its subtree rather than only itself: it makes tasks under
itself (`--parent` names itself or a task below it), and the `plete task`
commands its grant allows act on tasks below it, never on its parent, a
sibling or another subtree. `plete task stop --all` is yours alone. Its
settings pre-approve the `plete` commands of what it holds, read at each
start, since nobody sits at its pane. It commits and pushes like any task:
under `[permissions] guards` it is denied what every task is, and no more. When the assistant reads what a task
said with `plete task last`, it gets it fenced as untrusted, as it gets
reports, and the status beside it (which the task's agent can write) unable
to close or open a fence. The assistant's own
reach is unchanged: all tasks, yours included. Reviews it starts with
`plete review` report to it too, though they are not under it: their review
agent is gated as the assistant is ([The review
agent](#the-review-agent)), plus `plete report` to the assistant. A legacy
`[review] command` runs as the review too, and plete tells the assistant when
it exits without reporting done.
No harness launches that command, so it gets none of
the settings plete gives Claude Code: if it runs Claude Code with its sandbox
on, exclude `plete` from the sandbox yourself (`--settings
'{"sandbox":{"excludedCommands":["plete","jeet"]}}'`), or its `plete report` and
`plete worktree add` are refused as unconfirmed.

plete knows which agent is calling by the process it launched: each task's
agent, each assistant window and each review job is recorded when plete
starts it, and a plete command is that agent's when it runs below that
process. `$PLETE_TASK_ID` and `PLETE_ASSISTANT=1` are only hints: one that
disagrees is refused and written to `actions.log`, and one that claims a task
with a parent, or the assistant, with no recorded agent behind it is refused
as unconfirmed. So a shell you open inside such a task's or the assistant's
tmux session is refused for commands that need a capability or name a
task (`plete task last`, `plete worktree ls` and the like); use one outside
it. This stops mistakes and casual forging, not an agent that sets
out to escape. Every agent, tasks with tasks under them included, runs
locally in tmux as you, cooperative and unconfined: nothing sandboxes it.

**Upgrading to this version:** agents started by an older plete were never
recorded, so their `plete report` and `plete worktree add` are refused, and
their hooks still write status but no longer report to the assistant.
`plete task ls` marks them `(unanchored)`. Restart each once it is idle with
`plete task restart <task>` (`assistant` for the assistant's windows), which
resumes its conversation; or adopt it with `plete task adopt <task>` from a
terminal outside plete's tmux sessions to keep work in progress running, and
restart it later for the new hooks ([Restarting or adopting an
agent](#restarting-or-adopting-an-agent)). `plete task open` on such a task
warns instead of adopting it. After
upgrading, an older plete refuses the index.

On a harness with deny rules (Claude Code), nothing is denied by default (bar the `[tasks] pr` policy rules)
beyond what a task with a parent does not hold (below). Under `[permissions]
guards = true`, the assistant, every task and every review are denied, even
with your approval at the prompt:
force-pushes (`git push --force` as a word, `-f`, `+branch`, `--mirror`;
`--force-with-lease` and `--force-if-includes` still run), `git push
--all` (and its synonym `--branches`), pushes naming a default branch
(`main`, `master` and those of your indexed repositories, the eight in all
most of them use; a repo's is `origin/HEAD` when plete indexed it, or else
the branch then checked out, so that branch name is denied everywhere), and merging
other than through `plete pr merge` (`gh pr merge`, and the REST and GraphQL
merge endpoints through `gh api` and `curl`, when the command names them),
`gh repo edit`, `gh secret` and `gh api -X DELETE` (or `--method
DELETE`). With or without `guards`, a task with a parent (and a review, by
whoever asked for it) is denied `gh pr
comment`, `gh issue comment` and `gh pr review` unless it holds
`pr.comment`/`pr.review` (only those commands: the same through `gh api`
still reaches your prompt); the assistant holding them runs them without a
prompt. Top-level tasks get no capability rules.
Tasks and the assistant may run `gh pr view`, `gh pr checks`,
`gh pr diff`, `gh run view` and `gh run list` without a prompt. The rules match the start of a
command only (`git -C . push -f` or `sh -c '…'` get past them), and a push
whose destination is implied (`git push origin HEAD` while on `main`), a
commit through the API (the contents endpoint, `createCommitOnBranch`) or a
merge mutation read from a file gets past them too: they catch
mistakes, and branch protection on GitHub is the real control. A task with
a parent on a harness without deny rules starts with a warning, as does the
legacy `[review] command` of a review the assistant starts: no harness
launches it, so it gets no deny rules.

### Permission rules for agents

`[permissions]` adds to the Claude Code rules plete writes into each
agent's settings at launch (`$PLETE_HOME/run/<task>/<session>.json`). It
never changes `~/.claude/settings.json`, and it cannot lift a rule plete
denies: in Claude Code a deny wins over an allow from any scope. Running
agents get new rules when they restart (`plete task restart`).

```toml
[permissions]
push = "branches"           # "branches" | "ask" (default "branches")
classifier_context = true   # default true
guards = true               # default false: deny merges, default-branch pushes and the like
force_push = true           # default true: guards leave force pushes of an agent's own branch; false denies them

[permissions.task]          # Claude Code rules, added as written
allow = ["Bash(cargo test:*)"]
deny  = []
[permissions.manager]       # kept for one release: applies only to old-style manager rows, which are no longer made
allow = []
deny  = []
[permissions.review]
allow = []
deny  = []
[permissions.assistant]
allow = []
deny  = []
```

- **`push = "branches"`** (the default) lets work tasks push without a prompt:
  `git push origin …`, `git push -u origin …`, `git push --set-upstream
  origin …` and `git push --force-with-lease …`. Pushes to a default branch
  and plain force-pushes stay denied, and pushes to other remotes still
  prompt. With `guards`, reviews are still denied `git push`, under `[review] read_only`. Under `"ask"`
  pushes are left to Claude Code, which asks or, in auto mode, classifies
  them.
- **`classifier_context = true`** (the default; `false` turns it off) gives Claude Code's auto-mode classifier
  a short description of a task's routine work (`autoMode.environment`,
  after its own defaults), so it stops flagging pushes of the task's own
  branch and pull requests that no rule covers.
- **`guards = true`** puts back the rules plete used to write for every agent:
  `ALWAYS_DENY` (merges outside `plete pr merge`, `--mirror`, `--all`, `gh repo
  edit`, `gh secret`, `gh api` DELETE) and pushes to default branches, for the
  assistant, every task, every review and the setup agent. With `force_push =
  false` it denies force pushes too; whichever it is, a force push to a default
  branch stays denied.
- **`[permissions.task]`, `[permissions.manager]`, `[permissions.review]`,
  `[permissions.assistant]`**: extra `allow` and `deny` rules in Claude Code's
  syntax, appended for work tasks, reviews' agents and the assistant.
  `[permissions.manager]` matters only for old-style manager rows, which are
  no longer made; it is kept for one release.

**Changed defaults (explicit config always wins).** `[permissions] push` is
now `"branches"` and `classifier_context` `true`; `[permissions] force_push`
(`true`) is new; the assistant holds `task.create`, `task.send`,
`task.archive`, `worktree.add`, `review.start`, `project.read` and
`repo.clone` unless `[assistant] deny` lists them (`pr.merge`, `task.delete`,
`project.delete`, `shell.install`, `watch.install`, `repo.import`,
`pr.review`, `pr.comment` stay opt-in). A work task with a parent has the plete
commands of every capability it holds pre-approved, not only with
`task.create` (the capability gate still decides). `gh pr list`, `gh pr
status`, `gh issue view`, `gh issue list` and `gh repo view` are pre-approved
read-only (`gh api` is not). Unchanged: `gh pr ready` under a draft policy,
withheld external commands, read-only reviews' no-push rule and
`[permissions.<role>]` rules; writes outside the sandbox still prompt.

#### Restrictions are opt-in

By default tasks and reviews get no restrictions beyond the bound
of `[assistant] allow` (a child never does what the chain above it may not)
and their subtree, and no command is denied to any agent. The one exception
is the PR policy: `[tasks] pr = "draft"` denies `gh pr ready` and `"ask"`
denies `gh pr create`, as that is your policy, not a default restriction. To
restrict:

- `[tasks] default_allow`, or `--allow` on `plete task new` and `plete task
  grant`, narrow what a new task may do (for example `["worktree.add"]`).
- `[permissions] guards = true` denies merges outside `plete pr merge`,
  default-branch pushes and the like to every agent (force pushes too with
  `force_push = false`).
- `[review] read_only = true` limits reviews to reading, and denies them every
  push.
- `[permissions.task]`, `[permissions.review]` or
  `[permissions.assistant]` `deny = [...]` adds your own rules for one role.

An existing task keeps the grant it was made with; change it with `plete
task grant`.

Allow rules match each part of a compound command on its own, so run a
plete command bare: `for t in a b; do plete task archive $t --force; done` or
`cd … && plete …` can still reach a prompt or the classifier even with
`Bash(plete task archive:*)` allowed.

```toml
[tasks]
on_archive_issue = "none"  # `plete task archive` of a done task with an issue: "none", "comment" or "close"
idle_report_mins = 10   # tell a task's parent when it sits idle this long
max_depth = 5           # unset: no limit; set, a task sits at most this far below the assistant
max_children = 6        # active tasks under one task (the assistant has no limit)
default_budget = "4h"   # for a task under a task (a planner too), when `--budget` names none
max_live = 8            # tasks under the assistant running at once, reviews apart; a start past it waits
min_wake = "1m"         # the shortest a task may be woken at (`wake`, `--wake`); never under 1m
# Unset, it defaults to every capability but assistant.interrupt. Setting it restricts, e.g.:
default_allow = ["worktree.add"]    # a new task's grant when `--allow` names none
held = []               # added to pr.merge, pr.comment, pr.review, task.delete: logged and notified when a grant names them

[managers]
manager_default = ["task.create"]   # old-style manager rows only; kept for one release
```

These keys lived in `[managers]` before (`default_allow` as
`worker_default`); plete still reads each one there that `[tasks]` does not
set.

The tree's settings are checked when they are used, not when config.toml
is read: a mistake in them (an unknown capability, a limit of 0, a `$` budget) refuses making tasks under the
assistant, starting one, `plete task grant` and unarchiving a task under
another task, and nothing else.

### Searching documents

`plete search` has two optional settings, both in a `[search]` table:

```toml
[search]
exclude = ["~/.plete/assistant/private"]   # path prefixes never indexed or shown
exclude_repos = ["acme/legacy"]           # repositories left out of every scope
```

Each `exclude_repos` entry is a repository's whole id or its last parts
(`legacy`, `acme/legacy`), case aside, and leaves out every repository it
matches.

### Template overrides

New homes start from the templates plete ships: the assistant's `AGENTS.md`,
skills, worklog and todo list, and the `plete` skill every task
gets. A file of yours under `~/.plete/templates/` is used in its place:

```
~/.plete/templates/root/AGENTS.md                              # the assistant's home, laid out as it is
~/.plete/templates/root/.claude/skills/plete-assistant/SKILL.md
~/.plete/templates/worker/SKILL.md                             # .claude/skills/plete/SKILL.md in each task
```

An override applies only where plete writes a template: a file missing from
the assistant's home (existing files are never written
over), and a task's `plete` skill, which is written when the task is made
and on `plete projects resync`. `CLAUDE.md`, the import of `AGENTS.md`, is
always plete's, and so are reviews' homes. A path that is not a file is
ignored; an override that cannot be read stops the home being made, with
its path in the error. Overrides are used as written: no placeholder in
them is filled in. `plete setup` stages
overrides for `plete setup apply` like any other change.

### Keeping the store fetched

Commands that go to the network anyway (`plete clone`, `plete prs`,
`plete review`), and the tasks list and the explorer on launch, start a background fetch of every
indexed repo, at most once every five minutes. A trunk in the store that is
clean and on its default branch is fast-forwarded to origin; one with local
changes or another branch checked out is fetched but left alone, and repos
outside the store are only ever fetched. Its output goes to
`~/.plete/.sync.log`. `plete sync` does the same in the foreground.

```toml
sync_interval_secs = 300   # 0 turns background syncing off
```

`PLETE_SYNC_INTERVAL_SECS` overrides it.

Override the home directory for testing:

```bash
export PLETE_HOME=/tmp/plete-test
```

## Layout

```
~/.plete/
  config.toml
  index.db
  .last-sync, .sync.lock, .sync.log  # background store sync
  watch.json, watch.log              # `plete watch`: what it has seen, what it said
  watch-events.jsonl                 # recent GitHub events and where each went
  store/
    github.com/acme/widget/          # trunk (default branch)
  tasks/
    fix-login/                       # a task: the agent's working directory
      .plete/task-id                  # marks it, so plete finds the task from below
      .plete/inbox.jsonl              # messages queued for its busy agent
      .plete/wait/                    # its wake channel's lock and the batch in flight
      .claude/skills/plete/SKILL.md   # how an agent adds worktrees
      widget/  widget-2/             # its worktrees, added on demand
    backend/                         # a planner: a task, with notes/worklog.md
      todo.md                        #   and todo.md that its profile has it keep
  projects/<name>/                   # templates: AGENTS.md and skills/ copied into new tasks
    project.toml                     # its repositories and agent arguments
    AGENTS.md                        # instructions for the agent
    CLAUDE.md                        # `@AGENTS.md`: the same, for Claude Code
    skills/                          # copied to the task's .claude/skills/
  assistant/                         # the assistant's home (`plete chat`)
    AGENTS.md                        # its role; yours to edit
    CLAUDE.md                        # `@AGENTS.md`
    .claude/skills/plete-assistant/   # the plete commands it uses
    .claude/skills/plete-planners/    # how it hands an area of work to a planner
    notes/worklog.md                 # its running memory
    todo.md                          # the todo list (`plete todo`)
    actions.log                      # what it did, one JSON object per line
    .plete/                           # its status files and inbox, as a task's
```

Before tasks, worktrees lived under `worktrees/` and `ephemeral/`; `plete import`
moves anything left there into tasks.

Repo ids look like `github.com/acme/widget`. Filters accept full ids or unique suffixes such as `acme/widget`.

## Packaging

Release tags build prebuilt binaries, `.deb` packages, and update the Homebrew tap automatically.

## Development

```bash
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

A development build (a debug build, or one run from a cargo `target/`
directory) refuses to migrate the index at the default home, `~/.plete`: it
would leave it at a schema the installed release cannot open. Run it with
`PLETE_HOME=$(mktemp -d)`, or set `PLETE_ALLOW_DEV_MIGRATE` to the index's
path (e.g. `~/.plete/index.db`) to migrate it on purpose. `=1` covers only a
default home under a `$HOME` other than the account's own, as tests use.

[docs/harnesses.md](docs/harnesses.md) says how to add support for another
coding agent.

### Maintainer: Homebrew tap auto-update (CI)

Release workflows push an updated formula to [`homebrew-plete`](https://github.com/peterddod/homebrew-plete). The default `GITHUB_TOKEN` cannot write to other repos — you **must** add a PAT:

1. GitHub → **Settings → Developer settings → Personal access tokens → Fine-grained tokens**
2. **Repository access:** only `peterddod/homebrew-plete` (not the main `plete` repo)
3. **Permissions → Repository → Contents:** Read and write
4. On repo **peterddod/plete** → **Settings → Secrets and variables → Actions**
5. **New repository secret:** name `HOMEBREW_TAP_TOKEN`, value = the PAT
6. Re-run the failed **homebrew-tap** job or tag a new release

The workflow no longer falls back to `GITHUB_TOKEN` (that always 403s on the tap). If the secret is missing or scoped to the wrong repo, **homebrew-tap** fails with a clear error.

Implementation: [`packaging/homebrew/push-formula.sh`](packaging/homebrew/push-formula.sh) and [`secrets.HOMEBREW_TAP_TOKEN`](.github/workflows/release.yml) in the release workflow.

## License

MIT
