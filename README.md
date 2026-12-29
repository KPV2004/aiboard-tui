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

Download a prebuilt binary for **macOS** (Apple Silicon / Intel), **Linux** (`x86_64`), or **Windows** (`x86_64`) from [GitHub Releases](https://github.com/KPV2004/aiboard-tui/releases), or build from source with Git and Rust 1.96+:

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
| `1`–`5` | Open Board, Metrics, Proposals, Memory, or Chat |
| `n` / `e` / `d` | Create, edit, or delete a task |
| `r` / `x` | Run the selected task or cancel the active run |
| `Enter` / `o` | Focus the task log in Board. `v` toggles raw output and Esc returns to the cards |
| `a` | Approve a Review card from Board or its saved output |
| `G` / `V` / `p` | Create a Goal, open Goal Live Inspector, or pause/resume |
| `A` / `m` / `S` | Choose the agent, model, or skill (persisted per project) |
| `s` / `b` | Focus or collapse the Sidebar (shared in Board & Chat) |
| `Tab` / `Shift+Tab` | Switch tabs forward / backward (works from sidebars too) |
| `f` | Attach files from Board or Chat |
| `?` | Show keyboard shortcuts |

Live Task and Chat views show elapsed time and when output last arrived. A quiet run has produced no text output for at least 30 seconds. Live task output appears under the cards. Press `Enter` to focus it for scrolling, `v` to see raw output, or `x` to stop the task.

In a saved task transcript, press `H` for **Run History**. Use the arrow keys and Enter to open an attempt. Press `!` from Board or Chat, or `Ctrl+G` while composing, for **Needs Attention**. It lists queued questions and approvals for the current board. Press `d` to dismiss a queued question.

## Goal-Driven RSI Mode

Press `G` on **Board** (or type `/goal <objective> | <verify_cmd>` in **Chat**) to create a bounded autonomous Goal:

- Runs each iteration inside an isolated git worktree (`.aiboard/worktrees/<goal_id>`) and verifies progress against your check command.
- Protects `CONSTRAINTS.md`, `.aiboard/harness/`, and immutable eval suites with post-run integrity checks.
- Press `V` to open the **Goal Live Inspector**. At sign-off it opens a compact approval panel. Press `v` for the full report, changed files, and verification history.
- Automatically classifies provider/CLI errors (`429` quota, `503` capacity, `401` auth, invalid model, network) and opens an interactive recovery modal with **Switch model**, **Switch agent**, **Retry**, **Pause**, or custom **Other** input.
- Approving a verified Goal (`a`) commits and merges the worktree changes back into your main checkout, cleans up the worktree, and starts the next pending Goal automatically.
- Also available headlessly via `aiboard goal <create|list|status|start|pause|resume|approve|reject|cancel|audit>`.

## Write in Chat & Run Background Jobs

Press `c` to open **Chat** and start typing:

- **Live token streaming & smooth scroll:** `agy` and `claude` stream token-by-token via `stream-json` directly into Chat and Task Output. Scroll smoothly with trackpad/mouse wheel, `j`/`k`/`↑`/`↓` (with key repeat), or `PageUp`/`PageDown`.
- **Chat Threads sidebar:** Press `s` (or `T`) to focus the Threads sidebar, `n` to create a named thread, `Enter` to switch, `Esc`/`→` to return, and `b` to collapse. Each thread preserves its own transcript, draft, and context.
- **Multiline composer:** `Enter` sends; `Shift+Enter`, `Alt+Enter`, `Ctrl+Enter`, `Ctrl+J`, or `\` + `Enter` inserts a new line (Kitty keyboard protocol enabled for native macOS shortcuts). Multiline paste keeps its line breaks.
- **Editing:** `Ctrl+A` / `Cmd+A` selects all text in any input box for one-key delete or replace. `Up`, `Down`, `Home`, and `End` navigate the draft; `Tab` or `Esc` returns to the transcript while keeping your draft.
- **Short-term context & visibility:** Chat uses recent history from the active thread. Tasks carry their brief, and retries include the previous run's outcome and log tail. Internal context blocks and protocol directives are hidden by default — press `v` while browsing Chat or Task Output to inspect raw output.
- **Parallel sub-agents & terminal runner:** Use `/subagent <label> | <prompt>`, `/term <cmd>`, `/jobs`, and `/kill <id>` directly, or let Chat AI propose them (terminal commands require your explicit confirmation). Press `M` in Chat to toggle the **Live Jobs Monitor** side panel.

Chat shows **Threads** in the left sidebar. Press `T` while browsing Chat to focus it, then `n` to create a named thread or Enter to open the selected thread. Press `b` to collapse or restore it. Existing conversations appear under **Main**. Use the threaded version of AI Board to browse databases that contain named-thread messages, since older binaries read all messages for a project into one conversation.

## Attach several files

1. Select a card on **Board** or open **Chat**, then press `f`.
2. Enter one or more paths separated by commas, such as `docs/brief.md, notes/review notes.md`.
3. Press Enter to attach the batch. If a path is invalid, correct it before trying again.

Paths may be absolute or relative to the selected project. Repeated paths are added once. Attach an individual file with a comma in its name by entering its complete path on its own.

In Chat you can also type `/attach docs/brief.md, notes/review notes.md`, use `/attachments` to see the list, and use `/clear-files` to clear it. Text attachments add bounded excerpts to the agent prompt. Binary attachments are referenced by path.

<img src="docs/assets/aiboard-chat.png" alt="AI Board Project Control Chat with file attachments and automated task creation" width="100%" />

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The six crates cover domain types, SQLite persistence, agent execution, Graph Memory, harness improvement proposals, and the terminal UI.
