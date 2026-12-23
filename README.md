# beaver

A pixel beaver in your terminal that watches your Claude Code sessions. It runs on its own, outside Claude Code.

## What it shows

- **Woodpile:** one log per running Claude Code session, at most 8. A busy session's log has a glowing orange ring, a session waiting for you a pink one.
- **Beaver:**
  - stops and looks at you, with a bobbing pink "?", while a session waits for your answer to a question or a permission; this beats chewing and sleeping
  - chews a log while any session is busy
  - shows hearts when a session finishes (busy → idle, also after it waited for you), or once in 5 times dances with music notes
  - laughs at its own joke when you press `j`, with a shaking "HA HA"
  - talks when you open sessions or prompts, and when a new joke comes by itself
  - sleeps when no session has done anything for 5 minutes
  - is exhausted (half-closed eyes, slumped, a sweat drop) while a usage limit is at 100%, until that limit resets; this beats everything else
- **Usage panel:**
  - what the beaver is doing (waiting for you, working, watching, asleep, exhausted until a reset time)
  - your 5-hour and 7-day limits, with when they reset and how long until then
  - the total cost of the running sessions
  - your newest pull request on Azure DevOps
- **Sessions table:** for each running session, its name, folder, branch, state, model and effort (for example `Opus 5.5 · high`), context use and cost. A session shows `no status` until its status line has drawn once.
- **Note line:** "✔ … finished" when a session finishes, and errors. A finished note goes away when the beaver falls asleep; errors stay.
- **Speech area:** jokes, your sessions report (`~/recent-claude-sessions.md`) with resume commands, your last 60 prompts from all projects, your pull requests, or search results. Passwords and tokens in prompts are masked.

Text that does not fit its panel is cut and ends with `…`. When the key hints do not fit, `quit` and then `scroll` are left out; only if that is still too wide are the labels left out.

## Keys

| Key | Action |
|---|---|
| `/` | search the sessions report and your prompts (every word must match; `Enter` searches, `Esc` cancels) |
| `j` | another joke |
| `s` | sessions (press again for the next 4) |
| `b` | previous sessions |
| `r` | prompts (press again for older ones) |
| `n` | newer prompts |
| `p` | pull requests (press again to load them again) |
| `R` | make a new sessions report (see below) |
| `↑` `↓` `PgUp` `PgDn` `Home` | scroll the speech area |
| `q` / `Esc` / `Ctrl+C` | quit |

## Build and run

```bash
cd ~/beaver-tui
cargo run --release
```

To install it as a `beaver` command (in `~/.local/bin`):

```bash
cargo install --path ~/beaver-tui --root ~/.local
beaver
```

`--root ~/.local` is needed because Rust comes from Homebrew here, so the default folder, `~/.cargo/bin`, is not on `PATH`. `cargo install` always builds in release mode. Run it again after every change to update the `beaver` command.

To print one frame with your real data, for example at the width of a narrow panel:

```bash
PREVIEW_WIDTH=82 cargo test preview -- --ignored --nocapture
```

## Data it reads

- `~/.claude/sessions/<pid>.json`, every 3 seconds. The `.key` files in that folder are never opened. A session that moved its work to a background job shows the job's state, cost and model.
- `~/.claude/beaver-status/<session-id>.json`, for model, effort, cost, context and limits. Your status line script writes these each time Claude Code draws the status line: `~/.claude/beaver-feed.sh`, which draws nothing and only saves them. In esb-op the project's status line runs it and shows only the graft lines.
- `~/recent-claude-sessions.md` and the end of `~/.claude/history.jsonl`, every minute and when you press `s` or `r`.
- Your 20 newest pull requests, from `az` (Azure DevOps), at start, every 5 minutes and when you press `p`. If the sign-in has expired, the Usage panel says so.

## What it writes and runs

The beaver writes nothing on its own. Only `R` changes files:

- It runs `claude -p /sessions-report` in your home folder, in the background. That Claude may only run `~/luka/extract_sessions.py`, read files, and write `~/recent-claude-sessions.md`.
- Claude's output goes to `~/.claude/beaver-report.log`, so you can see why a report failed.

A terminal with true color (24-bit) is needed for the pixel colors. iTerm2, Ghostty, kitty, WezTerm and recent macOS Terminal versions support it.
