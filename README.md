# beaver

A pixel beaver in your terminal that watches your Claude Code sessions. It runs on its own, outside Claude Code.

## What it shows

- **Woodpile:** one log per running Claude Code session. A busy session's log has a glowing orange ring.
- **Beaver:**
  - chews a log while any session is busy
  - shows hearts when a session finishes (busy → idle)
  - talks when you open jokes, sessions or prompts
  - sleeps when no session has done anything for 5 minutes
- **Speech area:** jokes, your sessions report (`~/recent-claude-sessions.md`) with resume commands, or your last 60 prompts from all projects. Passwords and tokens in prompts are masked.

## Keys

| Key | Action |
|---|---|
| `j` | another joke |
| `s` | sessions (press again for the next 4) |
| `b` | previous sessions |
| `r` | prompts (press again for older ones) |
| `n` | newer prompts |
| `↑` `↓` `PgUp` `PgDn` | scroll the speech area |
| `q` / `Esc` | quit |

## Build and run

```bash
cd ~/beaver-tui
cargo run --release
```

To install it as a `beaver` command:

```bash
cargo install --path ~/beaver-tui
beaver
```

## Data it reads

- `~/.claude/sessions/<pid>.json`, every 3 seconds. The `.key` files in that folder are never opened.
- `~/recent-claude-sessions.md` and the end of `~/.claude/history.jsonl`, every minute and when you press `s` or `r`.

It writes nothing.

A terminal with true color (24-bit) is needed for the pixel colors. iTerm2, Ghostty, kitty, WezTerm and recent macOS Terminal versions support it.
