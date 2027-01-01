<div align="center">

<img src="docs/assets/pilotboard-icon.png" alt="PilotBoard Terminal Neon Icon" width="112" />

# PilotBoard

**A local terminal control deck for running coding agents, live streaming their work, and reviewing results across projects.**

![Rust 1.96+](https://img.shields.io/badge/Rust-1.96%2B-CE422B?style=flat-square)
![Ratatui](https://img.shields.io/badge/Terminal-Ratatui-635BFF?style=flat-square)
![SQLite](https://img.shields.io/badge/Storage-SQLite-003B57?style=flat-square)
![Platforms](https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-0EA5E9?style=flat-square)

<br />

<img src="docs/assets/aiboard-board.png" alt="PilotBoard Kanban TUI with projects sidebar and Markdown output preview" width="100%" />

</div>

```text
Backlog  →  In Progress  →  Review  →  Done
                r              a
```

Create tasks across several projects, run Claude Code, Codex, or Antigravity CLI, and inspect the output before approving work. Chat can turn a request and its attachments into task cards, spawn parallel sub-agents, or run terminal commands. Graph Memory stores project lessons, Goal-Driven RSI Mode iterates in isolated git worktrees until checks pass, and RSI proposals let you review harness changes before promoting them.

## Get started

### Quick install (macOS & Linux)

Install the latest prebuilt release with automatic SHA-256 verification:

```sh
curl -fsSL https://raw.githubusercontent.com/KPV2004/aiboard-tui/main/install.sh | sh
```

Optional environment variables: `PILOTBOARD_VERSION=v0.4.1` (pin a specific release), `PILOTBOARD_INSTALL_DIR=/usr/local/bin` (default: `~/.local/bin`).

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/KPV2004/aiboard-tui/main/install.ps1 | iex
```

### Download or build from source

Or download a prebuilt binary for **macOS** (Apple Silicon / Intel), **Linux** (`x86_64`), or **Windows** (`x86_64`) from [GitHub Releases](https://github.com/KPV2004/aiboard-tui/releases), or build from source with Git and Rust 1.96+:

```sh
git clone https://github.com/KPV2004/aiboard-tui.git
cd aiboard-tui
cargo install --path crates/aiboard-tui --locked
aiboard --root /path/to/your/project
```

Agent availability depends on the binaries on your `PATH` (`agy`, `claude`, `codex`). PilotBoard stores its SQLite database, run logs, worktrees, and harness inside `.aiboard/` under the root you open. Selected agent providers and models persist per project across restarts.

## Work on the board

| Key | Action |
| --- | --- |
| `1`–`6` | Open Board, Metrics, Proposals, Memory, Chat, or **Files** |
| `n` / `e` / `d` | Create (`Tab` for Details), edit, or delete a task (confirmed) |
| `r` / `x` | Run the selected task or cancel the active run |
| `Enter` / `o` | Focus the task log in Board. `v` toggles raw output and Esc returns to the cards |
| `a` | Approve a Review card from Board or its saved output |
| `Ctrl+P` | Search commands, **Open Plan**, projects, tasks, and Chat threads |
| `Ctrl+U` | Check the selected provider's account limits |
| `Ctrl+D` / `Q` | Edit prerequisites or toggle the isolated run queue for the selected task |
| `T` | Open **Sub-tasks Manager** (`a` add, `K`/`J` reorder, `A` agent, `r` run Sequential Supervised Pipeline) |
| `y` / Drag | Copy output (`y` latest reply/task/diff/goal, `Y` full Chat thread) or drag-select any text to auto-copy |
| `G` / `L` / `V` / `p` | Create a Goal (`Save goal` / `Save & start`), open Goals List, open Goal Inspector, or pause/resume |
| `A` / `m` / `S` | Choose the agent, model, or skill (persisted per project) |
| `s` / `b` | Focus or collapse the Sidebar (shared in Board, Chat, & Files) |
| `Tab` / `Shift+Tab` | Switch tabs forward / backward (works from sidebars too) |
| `f` | Attach files from Board or Chat |
| `?` | Open scrollable Help & Keyboard Shortcuts (`↑↓`/`PgUp`/`PgDn`/`g`) |

Kanban columns automatically scroll to keep the selected card in view (showing `↑N · ↓M` overflow counts) with accurate mouse-click hit-testing. Live Task and Chat views show elapsed time, detailed tool activity (`⚡ Run · <cmd>`, `✎ Write · <path>`, `▸ Read · <path>` with automatic secret redaction), and when output last arrived. A quiet run has produced no text output for at least 30 seconds. Press `Enter` to open the framed **Task Output** view (status Header Card, scrollable Output Body, and contextual Action Bar), `v` to toggle raw output, `y` to copy, or `x` to stop the task. You can also **drag-select text directly with the mouse** on any screen to auto-copy to your clipboard (pane-bounded so multi-line drags ignore sidebars).

### Ordered Sub-Tasks & Sequential Supervised Pipeline

Press **`T`** on any parent task on **Board** to manage ordered **Sub-tasks** (`a` add, `e` edit, `d` delete, `K`/`J` reorder `1 → 2 → 3`, `A` switch agent per sub-task). Press **`r`** on the parent card (or inside the Sub-tasks Manager) to run all unfinished sub-tasks sequentially in the shared workspace with zero file collisions: after each sub-task finishes, the parent task's agent reviews the output and diff (**Per-Step Supervisor Gate**, requesting up to 2 revisions before pausing for human inspection), then performs a **Final Integration Review** and moves the parent card to `Review` for your approval (`a`). Chat AI can also create or attach sub-tasks via `[ACTION:CREATE_SUBTASK]` / `[ACTION:ATTACH_SUBTASK]`, and headless CLI supports `aiboard task <list|add-subtask|attach-subtask|set-model>`.

In a saved task transcript, press `H` to choose a run and `D` to inspect that attempt's saved diff. From the diff, press `r` to save revision feedback and return the card to Backlog. Press `a` on a Review card or its latest passed attempt to approve it. A direct run can capture a diff when the Git project was clean at launch.

Press `!` from Board or Chat, or `Ctrl+G` while composing, to open **Activity**. It lists running work, questions, and review items across projects. Enter jumps to the item's source, `f` refreshes the list, and `d` dismisses a queued question. Questions are restored from SQLite if their source is still current.

Queue eligible Git tasks with `Q` to run up to two isolated workers at a time. The queue waits for prerequisites to reach Done. Approving an isolated attempt applies its reviewed patch to the project. Resolve any conflicting local changes before approving again. Waiting entries survive restart. If the app closes during an active attempt, use `Q` to queue that task again. Its worktree is retained under `.aiboard/logs/task-worktrees/<run-id>`.

<img src="docs/assets/pilotboard-palette.png" alt="PilotBoard Command Palette (Ctrl+P) searching commands, projects, tasks, and goals" width="100%" />

## Goal-Driven RSI Mode

Press `G` on **Board** (or type `/goal <objective> | <verify_cmd>` in **Chat**) to create a bounded autonomous Goal, or press `L` to open the **Goals List** when managing multiple Goals:

- **Smart verify command auto-detect & Save-only option:** Automatically detects default verify commands (`cargo test --offline --workspace`, `pnpm`/`bun`/`yarn`/`npm test`, `pytest`, `go test ./...`, or `true` for non-code/research folders). Press `Tab` in the Goal form to choose **`[Save goal]`** (default — saves without spawning) or **`[Save & start]`**.
- **Git & non-git workspaces:** Runs inside an isolated git worktree (`.aiboard/worktrees/<goal_id>`) for Git repos, or directly inside non-git folders (such as research/docs projects) using directory SHA-256 fingerprinting.
- **Guardrails:** Protects `CONSTRAINTS.md`, `.aiboard/harness/`, and immutable eval suites with post-run integrity checks.
- **Goal Live Inspector (`V`) & 2-Column Code Diff (`d`):** Shows full wrapped Goal details, check history, changed files, and a shared 2-column Diff viewer (`s` toggles Unified / Side-by-Side, `h`/`l` switches file list vs patch, `[/]` jumps hunks). Manage Goals directly from Inspector or Goals List (`l` list, `n` new, `e` edit, `D` delete, `A` switch agent, `T` spawn & run Board task, `[`/`]` switch Goals).
- **Interactive error recovery:** Classifies provider/CLI errors (`429` quota, `503` capacity, `401` auth, invalid model, network) and immediately pops up an interactive recovery modal with **Switch model**, **Switch agent**, **Retry**, **Pause**, or custom **Other** input.
- **Approve & Auto-Merge (`a`):** Commits and merges verified worktree changes back into your main checkout, cleans up the worktree, and starts the next pending Goal automatically.
- **Headless CLI:** Available via `aiboard goal <create|list|status|report|plan|run|pause|resume|approve|reject|cancel|audit>`.

<img src="docs/assets/pilotboard-goal.png" alt="PilotBoard Goal Inspector with syntax-colored Code Diff viewer and Goal CRUD controls" width="100%" />

### ADLC Loop integration

Install an `adlc-gate` build with `goal` and `verify` support at `~/.local/bin/adlc-gate` or set `ADLC_GATE_BIN` to its absolute path outside the project. Goal verification commands require macOS sandbox-exec or Linux bubblewrap. Check with `adlc-gate verify --profile restricted --probe`. Unavailable isolation blocks verification. The profile has no network, starts with an empty Cargo cache and omits node_modules. Prepare offline dependencies such as a Cargo vendor directory and source configuration. This also applies to integration tests that execute Goal commands.

```sh
aiboard goal report "$id" --json | adlc-gate goal preflight --json
aiboard goal plan "$id"
aiboard goal plan "$id" --apply --revision 1
```

Use your Goal ID and current revision. Apply creates Backlog cards once per criterion and revision. In Inspector, check the ADLC stage before reviewing. For optional approval checks, set `AIBOARD_ADLC_EVIDENCE_DIR` to a private absolute directory outside the checkout before starting the app. Follow the adlc-loop Skill's Goal workflow to prepare `<goal-id>.json` from `adlc-gate goal template`. Recheck evidence after any version change, including pending merge. These unsigned operator checks apply only to processes launched with the variable. Keep evidence outside worker access. Human sign-off is still required.

## Write in Chat & Run Background Jobs

Press `c` to open **Chat** and start typing:

- **Slash-command (`/`) & File-mention (`@`) autocomplete:** Type `/` at the start of the composer to browse slash commands (`/plan`, `/task`, `/goal`, `/term`, `/subagent`, `/routing`, `/remember`, etc.), or type `@` anywhere to fuzzy-search project files and auto-attach them with `Tab`/`Enter`.
- **Live token streaming & smooth scroll:** `agy` and `claude` stream token-by-token via `stream-json` directly into Chat and Task Output. Scroll smoothly with trackpad/mouse wheel, `j`/`k`/`↑`/`↓` (with key repeat), or `PageUp`/`PageDown`.
- **Chat Threads sidebar:** Press `s` (or `T`) to focus the Threads sidebar, `n` to create a named thread, `Enter` to switch, `Esc`/`→` to return, and `b` to collapse. Each thread preserves its own transcript, draft, and context.
- **Multiline composer:** `Enter` sends; `Shift+Enter`, `Alt+Enter`, `Ctrl+Enter`, `Ctrl+J`, or `\` + `Enter` inserts a new line (Kitty keyboard protocol enabled for native macOS shortcuts). Multiline paste keeps its line breaks.
- **Editing:** `Ctrl+A` / `Cmd+A` selects all text in any input box for one-key delete or replace. `Up`, `Down`, `Home`, and `End` navigate the draft; `Tab` or `Esc` returns to the transcript while keeping your draft.
- **Short-term context & visibility:** Chat uses recent history from the active thread. Tasks carry their brief, and retries include the previous run's outcome and log tail. Internal context blocks and protocol directives are hidden by default — press `v` while browsing Chat or Task Output to inspect raw output.
- **Parallel sub-agents & terminal runner:** Use `/subagent <label> | <prompt>`, `/term <cmd>`, `/jobs`, and `/kill <id>` directly, or let Chat AI propose them (terminal commands require your explicit confirmation). Press `M` in Chat to toggle the **Live Jobs Monitor** side panel.

Chat drafts are saved per project and thread. Use `[` and `]` to page through history, and `G` to return to the latest messages. In the Threads sidebar, use `e` to rename, `p` to pin, `a` to archive or restore, `z` to show archived threads, and `/` to search names and recent messages. Existing conversations appear under **Main**.

## Check provider limits

Press `Ctrl+U` or search for **Provider Limits** in `Ctrl+P`. The panel uses the provider selected in Chat or assigned to the selected Board task. It shows the remaining quota and local reset time for each available 5-hour and 1-week window. Press `r` to refresh and `Esc` to close.

The Chat composer, Task preview and editor, and Goal banner, editor and inspector show a compact balance that refreshes in the background. In a Task transcript or Goal inspector, `Ctrl+U` opens limits for that view. For Antigravity, `min` indicates the lowest reported balance per window when the selected model's group is unknown.

- **Codex** reads the ChatGPT account limits from the installed Codex CLI.
- **Antigravity** uses `agy usage --json` and lists the quota separately for each provider-reported model group.
- **Claude Code** reads the latest account limits reported by an optional status-line hook. To enable it, merge this setting into `~/.claude/settings.json`:

  ```json
  {
    "statusLine": {
      "type": "command",
      "command": "aiboard capture-claude-limits"
    }
  }
  ```

  Use the full binary path if `aiboard` is outside Claude Code's PATH. If you already have a status-line script, pass the same JSON input to the capture command inside your script and discard its stdout to preserve your existing display. After Claude Code reports quota during a session, PilotBoard shows the captured percentages, reset times and report time. Use `/usage` in Claude Code to see the account's current limits directly.

## Attach several files

1. Select a card on **Board** or open **Chat**, then press `f`.
2. Enter one or more paths separated by commas, such as `docs/brief.md, notes/review notes.md`.
3. Press Enter to attach the batch. If a path is invalid, correct it before trying again.

Paths may be absolute or relative to the selected project. Repeated paths are added once. Attach an individual file with a comma in its name by entering its complete path on its own.

In Chat you can also type `/attach docs/brief.md, notes/review notes.md`, use `/attachments` to see the list, and use `/clear-files` to clear it. Text attachments add bounded excerpts to the agent prompt. Binary attachments are referenced by path.

<img src="docs/assets/aiboard-chat.png" alt="AI Board Project Control Chat with file attachments and automated task creation" width="100%" />

## Assisted workflows

| Where | Control | What happens |
| --- | --- | --- |
| Board or Chat | `Ctrl+K` | Inspect the next request. Use ↑/↓ to select a section, Space to toggle optional context and PgUp/PgDn to read it. Enter runs the selected task or applies the choices to the matching Chat draft. Esc cancels. |
| Board, task output or Chat | `t` | Expand or fold the activity timeline. Supported tool events show elapsed seconds. Plain streams show the latest readable output. A quiet period means no new text for 30 seconds. |
| Activity | `!` or `Ctrl+G` | Open questions, reviews, recent outcomes and low-quota notices. Enter jumps to the source. Use `d` to dismiss recent notices, and `n` on macOS to toggle generic desktop alerts for this session. |
| Board | `Ctrl+R` | Toggle multi-agent review for the project. This sends the task context and diff to Codex for planning and review. The implementer uses the assigned or routed provider. |
| Done card | `W` | Edit a project lesson. Esc saves the local draft. Enter previews publication and `y` writes the note to project memory and `wiki/<run-id>.md`. Esc backs out of confirmation. |

### Provider fallback

Routing is off by default. In Chat, enter `/routing add codex <model>` or `/routing add agy Gemini Pro` once per destination, in priority order. Check the list with `/routing` and use `/routing on` only if you consent to sending the request, including selected files and history, to those providers. Use `/routing off` to stop switching or `/routing clear` to remove destinations.

Before a regular Chat or Task dispatch, a fresh balance below 10% in either window can select the first configured destination with enough reported quota. Unknown or stale balances do not trigger switching. The footer shows the destination before launch. Active processes and project defaults stay unchanged. Planning and independent review require Codex.

### Plan a change in Chat (Visual Plan Editor)

1. Press `o` in **Chat** to toggle **Plan** mode, or press `p` (or `Open Plan` in `Ctrl+P`) to open the **Visual Plan Editor** directly without writing JSON.
2. When generating a plan with a non-Codex provider (`agy` / `claude`), PilotBoard prompts you to either **switch to Codex (read-only sandbox)**, **continue with your active provider** (prompt-only read-only with warning; `[ACTION:...]` directives remain ignored), or **author manually in the Visual Plan Editor**.
3. Add (`a`), duplicate (`c`), reorder (`K`/`J` — dependencies follow steps by stable ID), delete (`d`, blocked if referenced), and edit each step's title, description, and `"Wait for"` checklist (`Enter`).
4. Press `r` to review counts (`Ready` / `Waiting`), approve (`a`), create tasks atomically in Backlog (`Enter`/`c` — no agent starts yet), and open them on Board (`Enter`/`o`). Revision fencing protects against concurrent edits with a Conflict Compare view. Legacy `/plan` slash commands remain supported.

## Browse & Edit Files (`6 Files`), Metrics (`2`), Proposals (`3`), & Memory (`4`)

- **Metrics & Observability (`2`):** Top KPI overview strip (total runs, 1st-pass rate, avg retries, avg duration, provider quota), **Agent / Role Performance** table with 1st-pass mini-bars and human-readable durations (`1m 19s`), **Failure Breakdown** & **Agent Routing Scoreboard**, plus an interactive **Recent Runs** list (`↑↓` select, `f` All/Failed, `Enter` jump directly to the Task on Board).
- **RSI Proposals & Harness Control (`3`):** Top RSI health strip (`● Healthy` / `QUARANTINED`, Pending/Promoted/Rejected counters, Golden count), scrollable proposals list with status/eval badges, persistent **Harness Version History & Golden Benchmarks** panel, **Proposal Diff & Trace Evidence** with `+N/-M` diff stats and Shadow A/B Eval progress bar, and status-aware action bar (`Pending`: `e` Eval / `a` Approve / `d` Reject; `Promoted`: `u` Rollback / `n` New / `R` Retro / `g` Golden).
- **Project File Tree & Hybrid Code Editor (`6`):** Lazy bounded project tree with git status badges (`M`/`A`/`?`/`D`), `/` filename filter, pure-Rust syntax highlighting, `Ctrl+F` in-file search (`n`/`N`), `G` project-wide grep jump-to-line, `i` built-in editor (`Ctrl+S` atomic save, `Ctrl+Z`/`Y` undo/redo), `d` per-file git diff, and `E` external `$EDITOR` handoff. Press `@` to attach and reference `file:line` in Chat, or `T` to create a linked Task.
- **Graph Memory (`4`):** Search (`/`), filter by kind (`f`), jump to source Task (`g`), write a project-local Wiki note (`w`, atomic & symlink-safe), or promote (`a`) / delete (`d`) with explicit confirmation modals (`Esc` cancels with zero writes).

Multi-agent review requires a Git project. The planner and independent reviewer use read-only Codex calls. Implementation runs in a separate Git worktree. Review stops after at most two revisions, cancellation, failure or timeout. Inspect the saved log and patch before pressing `a` to integrate a passing attempt. Review does not approve its own changes.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The six crates cover domain types, SQLite persistence, agent execution, Graph Memory, harness improvement proposals, and the terminal UI.
