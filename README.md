# FORGE

[![CI](https://github.com/ntwarikbrian/FORGE/actions/workflows/ci.yml/badge.svg)](https://github.com/ntwarikbrian/FORGE/actions/workflows/ci.yml)

FORGE is a local-first coding-agent harness written in Rust. It runs LLM-driven
coding agents against your filesystem and shell through a full-screen **TUI**, a
**headless CLI**, or a **JSON-RPC server** — with per-tool permission prompts,
session persistence, skills, orchestration, and first-class tracing/benchmarking.

It is built as three layered crates so the generic agent runtime stays separate
from the coding harness (and from any single LLM provider).

```
ai             LLM streaming primitives: providers, model catalog, auth, streams
agent          generic agent loop: tools, events, compaction, stats, orchestration
coding-agent   the `forge` binary: TUI, CLI, serve mode, tools, sessions, traces
```

## Features

- **Interactive TUI** — streaming chat, sidebar, thread inspector, and a
  first-run model/provider picker with inline API-key entry.
- **Headless mode** — `--prompt` runs an agent to completion and exits; ideal for
  scripting and benchmarks.
- **Serve mode** — `serve` exposes a JSON-RPC server over stdio so orchestrators
  can drive FORGE as a backend.
- **Multi-provider** — NVIDIA NIM, OpenAI (incl. Codex OAuth), Anthropic, and
  OpenRouter out of the box; OpenRouter-fronted families (Qwen, Kimi, DeepSeek,
  Grok, …) ride the OpenAI-compatible backend.
- **Tools** — shell, file read/write/edit, glob/grep, web fetch/search, subagents,
  todos, plus in-process orchestration (`thread`, `query`, `document`, `log`,
  `from_id`, `py_repl`).
- **Permissions** — read-only tools auto-allow; mutating tools (`bash`,
  `file_edit`, `file_write`, `subagent`) prompt unless `--yolo`.
- **Sessions & traces** — JSONL session history and structured run traces under
  `~/.forge/`.
- **Skills** — auto-discovered markdown skills, invokable via `/skill:<name>`.
- **Benchmark-friendly** — `--stats` / `--stats-json` instrumentation, `--task-id`,
  and a `benchmarks/` suite.

## Quick start

Requires a stable Rust toolchain (edition 2021).

```bash
# Build the `forge` binary
cargo build --release -p coding-agent
# → target/release/forge  (Windows: forge.exe)

# Or run directly from the workspace
cargo run -p coding-agent
```

**First interactive run:** with no model or API key configured, FORGE opens a
model/provider popup. Pick a provider, type the API key when prompted (masked),
and press Enter — the key is saved to `~/.forge/.env`, the model to
`~/.forge/config.toml`, and you drop straight into chat. Later runs skip the
picker.

**Or configure via environment / config:**

```bash
# bash/zsh
export NVIDIA_API_KEY="nvapi-..."
cargo run -p coding-agent -- -m qwen/qwen4-35b-a3b

# PowerShell
$env:NVIDIA_API_KEY="nvapi-..."
cargo run -p coding-agent -- -m qwen/qwen4-35b-a3b
```

```toml
# ~/.forge/config.toml
model = "qwen/qwen4-35b-a3b"
```

List everything the catalog knows about:

```bash
forge models                          # all models
forge models --provider anthropic     # one provider
```

## Usage

### Interactive TUI (default)

```bash
forge                 # current directory, new session
forge --resume        # resume the most recent session
forge --session <id>  # resume a specific session
forge --no-session    # ephemeral, no persistence
```

Type a message and press Enter. `Tab` cycles focus between the editor, chat, and
sidebar. See [TUI reference](#tui-reference) for commands and keybindings.

### Headless / one-shot

```bash
forge --prompt "List all Rust files and summarize the workspace"
forge -m claude-haiku-4-5 --prompt "Explain this repo"
forge --prompt - < task.md        # read the prompt from stdin
```

Text deltas stream to stdout; tool events go to stderr. The agent loops
autonomously until done, then exits.

### Serve mode (JSON-RPC over stdio)

```bash
forge serve --cwd . --model qwen/qwen4-35b-a3b
```

One session per process; used as a backend for orchestrators such as Hive.

### Stats & tracing

```bash
forge --prompt "..." --stats                 # human-readable summary to stderr
forge --prompt "..." --stats-json stats.json # machine-readable JSON
forge --prompt "..." --trace-output ./trace  # run.json + trace.jsonl here
```

## Providers & configuration

| Provider    | API key env var       | Example model          | Notes              |
|-------------|-----------------------|------------------------|--------------------|
| `nvidia`    | `NVIDIA_API_KEY`      | `qwen/qwen4-35b-a3b`   | NVIDIA NIM         |
| `openai`    | `OPENAI_API_KEY`      | `gpt-5.4-mini`         | or `codex login`   |
| `anthropic` | `ANTHROPIC_API_KEY`   | `claude-haiku-4-5`     |                    |
| `openrouter`| `OPENROUTER_API_KEY`  | `qwen/qwen3.5-397b-a17b` | many model families |

Model resolution order: `-m/--model` → `FORGE_MODEL` env → `~/.forge/config.toml`
`model` → picker (interactive) / default.

Keys entered in the TUI picker are written to `~/.forge/.env` and reloaded on
startup (real environment variables always take precedence). `~/.forge/` also
holds `sessions/` and `traces/`; all three are git-ignored.

**Automatic model fallback.** Some providers report an unhealthy hosted model
as a client error — NVIDIA NIM, for example, answers
`nvidia/nemotron-3-ultra-550b-a55b` with `HTTP 400 ... "DEGRADED function
cannot be invoked"` while that deployment is degraded. FORGE recognises these
provider-outage errors and, before any output has been streamed, retries the
turn with the next healthy model from the same provider (catalog order, up to
three). The TUI handles this silently and labels the reply with the model that
actually answered; the one-shot CLI prints a single concise
`[model] ... unavailable; falling back to ...` notice, and traces record a
`model_fallback` event. Genuine malformed-request 400s are never treated as
outages — they surface as a short `[error]` line (TUI) or on stderr (CLI).
Set `FORGE_DISABLE_MODEL_FALLBACK=1` to require the exact configured model and
surface the provider error instead.

## Tools

**Direct tools (enabled by default):**

| Tool         | Default policy | What it does                                  |
|--------------|----------------|-----------------------------------------------|
| `bash`       | ask            | Run shell commands (timeout, cancellation)    |
| `file_read`  | allow          | Read text files with line numbers             |
| `file_edit`  | ask            | Exact-match string replacement (fuzzy fallback)|
| `file_write` | ask            | Write files, creating parent dirs             |
| `glob`       | allow          | Find files by name pattern                    |
| `grep`       | allow          | Search file contents by regex                 |
| `web_fetch`  | allow          | Fetch a URL                                   |
| `web_search` | allow          | Exa-backed web search (needs `EXA_API_KEY`)   |
| `subagent`   | ask            | Delegate a task to a subprocess agent         |
| `todo`       | allow          | Track a progress checklist                    |

**Orchestration tools:** `thread`, `query`, `document`, `log`, `from_id`,
`py_repl` (persistent Python orchestration).

Restrict the tool set with `--tools`:

```bash
forge --tools file_read,grep,glob --prompt "What does this module do?"
```

## CLI reference

```text
forge [OPTIONS] [SUBCOMMAND]

Subcommands:
  serve            Start a JSON-RPC server on stdio
  models [--provider <P>]   List available models

Options:
  -p, --prompt <TEXT>       Run non-interactively, then exit ("-" reads stdin)
  -m, --model <ID>          Model ID
      --system-prompt <P>   Override the default system prompt
      --stats               Print performance stats to stderr at end of run
      --stats-json <PATH>   Write JSON stats to a file
      --session <ID>        Resume a specific session
      --resume              Resume the most recent session
      --no-session          Run ephemeral (no persistence)
      --tools <A,B,...>     Comma-separated tool allowlist
      --yolo                Auto-approve all tool permissions
      --thinking <LEVEL>    off|minimal|low|medium|high|xhigh
      --no-skills           Disable skill discovery
      --skill <PATH>        Load a skill from a path (repeatable)
      --trace-output <DIR>  Trace output directory (run.json + trace.jsonl)
      --task-id <ID>        Task ID for benchmark identification
```

## TUI reference

**Slash-command menu**

Type `/` as the **first character** of the prompt to open a navigable command
menu right above the editor (a `/` typed mid-prompt never triggers it). Keep
typing to filter, move with `↑`/`↓` (or the mouse wheel), and press `Enter` to
run the highlighted command — commands that take arguments (for example
`/thinking`) are completed into the editor instead. `Tab` completes the
highlighted command, `Esc` dismisses the menu while keeping the typed text,
and rows are mouse-clickable. Typing a space (command arguments) or clearing
the leading `/` closes the menu.

**Slash commands**

| Command            | Action                                      |
|--------------------|---------------------------------------------|
| `/model [id]`      | Switch model (opens the picker without id)  |
| `/new`             | Start a new session (clears the conversation)|
| `/connect`         | Show the connected provider, model, API key, and session |
| `/help`            | Show help                                   |
| `/clear`           | Clear output                                |
| `/thinking <lvl>`  | Set thinking: off\|low\|medium\|high        |
| `/skills`          | List available skills                       |
| `/compact`         | Show token/context stats                    |
| `/sessions`        | List sessions for this directory            |
| `/resume [id]`     | Resume a session (latest if no id)          |
| `/yolo`            | Toggle auto-approve all tools               |
| `/debug`           | Toggle debug logging                        |
| `/skill:<name>`    | Run a skill                                 |

**Keybindings**

| Key       | Action                          |
|-----------|---------------------------------|
| `Ctrl-T`  | Cycle thinking level            |
| `Ctrl-C`  | Abort / exit                    |
| `Ctrl-D`  | Exit                            |
| `Tab`     | Cycle focus (editor/chat/sidebar)|
| `j`/`k`   | Scroll / navigate               |
| `J`/`K`   | Jump between messages           |
| `Space`   | Expand / collapse               |
| `Enter`   | Inspect thread (sidebar)        |
| `Esc`     | Close modal / back              |

## Skills

Skills are markdown files discovered automatically (and from `--skill <path>`).
List them with `/skills` and run one with `/skill:<name>`. Disable discovery with
`--no-skills` or `skills = false` in `~/.forge/config.toml`. The repo ships an
example skill at `.forge/skills/sitrep/`.

## Development

```bash
cargo build --workspace        # build everything
cargo test  --workspace        # run the test suite (offline by default)
cargo fmt   --all --check      # formatting gate (CI)
cargo clippy -- -D warnings    # lint gate (CI)
```

- Unit tests are fully offline and deterministic. Live provider tests are
  double-gated behind an API key **and** `RUN_LIVE_PROVIDER_TESTS=1`.
- CI (`.github/workflows/ci.yml`) runs format, clippy, tests, coverage, and a
  static musl Linux build published as the `forge-x86_64-unknown-linux-musl`
  release asset. The benchmark job is temporarily disabled pending a rework for
  Criterion.

## Project layout

```
ai/             LLM providers, model catalog, auth, streaming
agent/          generic agent loop, events, compaction, orchestration state
coding-agent/   the `forge` binary: TUI, CLI, serve, tools, sessions, traces
benchmarks/     benchmark suite and harness
tools/          auxiliary tooling (forge-trace: a trace-viewer TUI)
scripts/        benchmark and codegen helpers
docs/           deeper design & status documentation
```

## Further reading

- [`docs/overview.md`](docs/overview.md) — architecture deep-dive
- [`docs/implementation.md`](docs/implementation.md) — current implementation status
- [`docs/benchmarking.md`](docs/benchmarking.md) — benchmarking design
- [`docs/releases.md`](docs/releases.md) — release & container-install process
- [`tools/forge-trace/README.md`](tools/forge-trace/README.md) — trace viewer