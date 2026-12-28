<div align="center">

# AI Board

**A local Kanban board for running coding agents and reviewing their work in your terminal.**

![Rust 1.96+](https://img.shields.io/badge/Rust-1.96%2B-CE422B?style=flat-square)
![Ratatui](https://img.shields.io/badge/Terminal-Ratatui-635BFF?style=flat-square)
![SQLite](https://img.shields.io/badge/Storage-SQLite-003B57?style=flat-square)

<br />

<img src="docs/assets/aiboard-board.png" alt="AI Board Kanban TUI with projects sidebar and Markdown output preview" width="100%" />

</div>

```text
Backlog  →  In Progress  →  Review  →  Done
                r              a
```

Create tasks across several projects, run Claude Code, Codex, or Antigravity CLI, and inspect the output before approving work. Chat can turn a request and its attachments into task cards. Graph Memory stores project lessons, and RSI proposals give you a place to inspect suggested harness changes.

## Get started

You need Git, Rust 1.96 or newer to build from source, and a terminal that supports keyboard input. Install and sign in to the agent CLI you want to use before running a task.

```sh
git clone https://github.com/KPV2004/aiboard-tui.git
cd aiboard-tui
cargo install --path crates/aiboard-tui --locked
aiboard --root /path/to/your/project
```

Agent availability depends on the binaries on your `PATH`. AI Board stores its SQLite database, run logs, and harness inside `.aiboard/` under the root you open.

## Work on the board

| Key | Action |
| --- | --- |
| `1`–`5` | Open Board, Metrics, Proposals, Memory, or Chat |
| `n` / `e` | Create a task or edit its title and description |
| `r` / `x` | Run the selected task or cancel the active run |
| `Enter` / `o` | View task output |
| `a` | Approve a Review card from Board or its saved output |
| `A` / `m` / `S` | Choose the agent, model, or skill |
| `f` | Attach files from Board or Chat |
| `?` | Show keyboard shortcuts |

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
