# Rakumux

**A terminal multiplexer for coding agents.**

[rakumux.com](https://rakumux.com) · [Docs](https://docs.rakumux.com) · [Sign up](https://rakumux.com/sign-up) · [Releases](https://github.com/humanunsupervised/rakumux/releases) · [Pricing](https://rakumux.com/pricing)

楽 (*raku*) means easy, and read *gaku* it means music: tmux, made easy.

![Rakumux: the session list with where each session works, a live Claude Code session and the Inbox](assets/rakumux-screenshot.png)

Run Claude Code, Codex, OpenCode, GitHub Copilot, Cursor, Pi, Grok, Kimi Code, Droid, Amp and
Antigravity side by side, on your own subscriptions, along with any other program. Rakumux shows which agent is working, which needs you and which has finished. Your
sessions keep running when you close the window, lose SSH or reboot.

- **Every session in one list.** Group it by status, folder or app, with live previews. Pin,
  reorder and filter your sessions.
- **Your agent's native keys.** In a session every key goes to the program. A single key,
  `Ctrl-\`, switches to Rakumux.
- **Sessions outlive the UI.** One background server owns every terminal. After a crash or a
  reboot, agents resume their conversation.
- **Answer from anywhere** (optional free account, [by invitation for now](https://rakumux.com/sign-up)). Read your agents' replies on rakumux.com in
  any browser, including your phone's, and write back. No VPN or open port.
- **Scriptable.** A CLI, a local HTTP API and an MCP server, so agents can drive sessions too.

Free and open source (Apache-2.0), for macOS and Linux. No tmux, git or VPN required.

## Install

```bash
curl -fsSL https://rakumux.com/install.sh | bash
```

The installer:

- picks the build for your machine (macOS Apple Silicon, macOS Intel or Linux x64);
- checks the release's signature (with `minisign` or OpenSSL 3, if you have one) and the download
  against its SHA-256 checksums;
- installs where Rakumux can update itself: into `/usr/local` when you can write there without
  `sudo`, otherwise into `~/.local` (it tells you if `~/.local/bin` isn't on your `PATH` yet).
  Run again, it updates the copy it installed, and moves one it can't update.

To choose the folder yourself (it asks for `sudo` when it needs to):

```bash
curl -fsSL https://rakumux.com/install.sh | PREFIX=/usr/local bash
```

This gives you three commands:

- `rakumux`: the app and the CLI;
- `rakumux-mcp`: the MCP server for agents;
- `rakumux-api`: the local HTTP API.

The session server, `rakumux-ptyd`, is installed alongside them. Rakumux needs nothing else at
runtime besides bash.

**Update:** binary installs update themselves (Settings → Update automatically); press `U` in
Rakumux mode to update now, or re-run the installer. Only signed releases install. Running
sessions stay up.

For npm (`npm install -g rakumux`), release tarballs, uninstalling and troubleshooting, see the
[installation guide](install/INSTALL.md).

## Quick start

```bash
cd ~/code/my-app
rakumux
```

1. Press `n`, then `Enter` to start a session on this machine. In its shell, run `claude`, `codex`, `opencode` or
   anything else.
2. Press `Ctrl-\` to switch to Rakumux mode. The footer turns orange.
3. Use `↑`/`↓` to pick a session, `Enter` to go back in, and `n` to choose where to start another.
4. Press `q` to quit. Your sessions keep running, and `rakumux` brings them back.

### Two modes, one key

| Mode | Footer | Keys go to | Switch to it |
|---|---|---|---|
| Session | blue | the program, so your agent's shortcuts all work | `Enter` on a session |
| Rakumux | orange | Rakumux | `Ctrl-\` |

Rakumux claims only one key, so it never overrides your agent's shortcuts. To send `Ctrl-\`
itself to the program, press `\` in Rakumux mode. To use another key, set
`sessions.rakumux_key` in `~/.rakumux/config.json`.

### Rakumux mode keys

| Key | Action |
|---|---|
| `↑` `↓` or `j` `k` | Select a session |
| `Enter` | Go into it (also restarts or revives an ended one) |
| `Esc` | Back to the session you came from |
| `Tab` / `1`–`9` | Last session / that session |
| `n` | New session. Use `↑` `↓` to choose a machine or Sprite and `Enter` to start |
| `N` | Open the same picker with Sprite selected |
| `←` `→` | Group by Workspaces, Status, Agent or Machines (when another daemon is connected) |
| `f` | Open Catchup or return to sessions. Press `Enter` on a question to open its session |
| `t` | Show, focus or hide rtop |
| `P` / `/` | Filter by folder / by text |
| `p` | Pin or unpin |
| `w` / `W` | Workspaces: switch, add, rename (`e`) or delete (`d`) / move the session to another workspace |
| `J` `K` | Move down or up (or drag the session) |
| `r` | Rename |
| `x` / `d` | Close (end its program) / delete |
| `H` | Session history: bring back a deleted session |
| `v` | Layout: Master detail or Tabs |
| `T` | Terminal panel: the session's own scratch shells (`+` adds a tab) below or beside it, where it was last |
| `\|` / `-` | Terminal panel beside / below the session (moves it while it's open) |
| `z` | Full screen |
| `?` / `,` | Help / Settings (every key, searchable) |
| `U` | Update |
| `q` | Quit (sessions keep running) |

The mouse works too: click to select, drag to reorder, and drag the divider to resize.

## How sessions work

A session is a folder and a terminal. Press `n` or click **+ New session** to choose where
it runs. The local machine is selected first, even when you're viewing a remote session.
When peers are connected, the picker shows the local hostname marked **(local)**, then
each connected machine by name. Click a row or press `Enter` to confirm. `Esc` cancels.

A local session starts in the current local folder or selected worktree. A peer starts
its own shell in a matching folder under its home directory if one exists, otherwise
in its home directory. **Sprite** opens your [remote development environment](tui/SESSION_DESTINATIONS.md).
The first Sprite launch offers a dev machine profile. Approve a profile to choose a fresh
task Sprite or reuse a machine. Review tool installs and project settings separately.
Manage profiles and task machines in Settings. Save your work before removing a task Sprite.

From the CLI, `rakumux new --cwd DIR` starts a local session directly.

### The list

Use `←` and `→` to group sessions by **Workspaces**, **Status** or **Agent**.
**Machines** appears when the local daemon connects to another Rakumux machine.
The local machine comes first. Pinned sessions lead each machine's list, including
machines with only pins. Other tabs keep their shared **Pin** section.
If the last peer disconnects while you're on Machines, the list returns to Status.

Press `f` to open **Catchup**. Each unanswered agent question or permission prompt
has its own card, even when one agent asks several questions together. Press `Enter`
on a request to open its session. Opening the session leaves the request in Catchup
until you answer or dismiss the prompt. Catchup includes questions from heartbeat
runs and sessions they start. Routine heartbeat updates stay in Heartbeats.
Other sessions show their latest turn.
Press `Esc` or `f` to return to the session list.

`B` shows your **Heartbeats**: commands Rakumux runs on a clock, such as `claude
--dangerously-skip-permissions "<prompt>"` every morning, each run a new session. `n` (or
`+ New heartbeat`) makes one: its schedule, agent, arguments (suggested as you type) and prompt.
A long prompt, typed or pasted, scrolls there and when you read it (`PgUp` `PgDn`, the wheel).
`c` edits it (`Ctrl-S` saves), `d` twice deletes it. `Enter` shows one with every run it made,
and under each run the sessions it started (`rakumux new --detach` from the run, also in a
linked worktree of its folder's repository with `--cwd`): the session pane shows the selected
one, live while it runs, and `Enter` goes into it (`rakumux heartbeat runs <name>` lists them
too). A run's sessions are in no session list and go to the session history with their run. An agent in a session can make, change and run
one with no approval from you (`rakumux heartbeat add|update|run`, or `create_heartbeat`,
`update_heartbeat` and `run_heartbeat` over MCP): what it makes is on at once, and `Ask agent` in
the form has an agent set one up, on once it saves the prompt and schedule. `e` turns a paused one
back on.

`t` shows **rtop** in a drawer on the right: the CPU, memory and network this machine, Rakumux and
each session's processes use, graphed over the last few minutes as btop does. `s` sorts, `←` `→` fold a session's processes, `Enter` goes
into it; `t` hides it.

### Status

Rakumux reads each agent's status from its screen. The [activity hooks](#coding-agents) make it
exact.

An ended session keeps its last screen:

- **exited**: its program ended. `Enter` restarts it.
- **dead**: its terminal is gone, for example after `rakumux daemon stop`. `Enter` revives it,
  resuming the agent's conversation.

A deleted session leaves the list but stays in the **session history** for 90 days, on this
machine. `H` (or Settings → Session history) searches it; `Enter` brings one back and resumes it.

### The server

One server per user, `rakumux-ptyd`, owns every terminal. It starts when first needed and keeps
running with no window open. Any number of windows can connect at once, from any login: SSH, mosh
or a phone.

- **Restart:** `rakumux daemon restart` swaps in a new version without stopping your programs.
- **Recovery:** after a crash or a reboot, the sessions that were running come back by
  themselves. Claude Code, Codex, OpenCode, GitHub Copilot, Cursor, Pi, Grok Build, Kimi Code,
  Droid, Amp and Antigravity return in the same conversation. Other programs have their command typed at the
  prompt.

## Command line

```bash
rakumux new --name dev                          # create a session and attach
rakumux new --detach --name web -- npm run dev  # start a program in the background
rakumux ls --all                                # sessions of every folder
rakumux attach dev                              # full screen; Ctrl-\ then d detaches
rakumux rename dev api
rakumux pin dev
rakumux kill dev
rakumux rm dev
rakumux history                                 # deleted sessions; rakumux restore <id> brings one back
rakumux workspace move dev Launch               # also ls, add, rename, rm; --none: No workspace
rakumux daemon status                           # also start, stop, restart, logs
rakumux --help
```

`rakumux ls` lists only the current folder's sessions; `--all` lists every folder's, with the
sessions heartbeat runs started (marked with their heartbeat and run), which `ls` leaves out.

For scripts and agents, `rakumux session list|get|read|wait|report` print JSON.

## Coding agents

Rakumux runs any agent as it is. Two extras are optional.

### Activity hooks

The hooks report exactly when an agent is working, needs input or is done. They also report its
subagents and the worktree it's working in.

```bash
rakumux session hook-config --agent claude             # merge the printed hooks into ~/.claude/settings.json
rakumux session hook-config --agent codex              # merge into ~/.codex/hooks.json, then trust them in /hooks
rakumux session hook-config --agent cursor-agent       # Cursor: merge into ~/.cursor/hooks.json
rakumux session hook-config --agent droid              # Droid: merge into ~/.factory/hooks.json
rakumux session hook-config --agent copilot --install  # GitHub Copilot: writes ~/.copilot/hooks/rakumux.json
rakumux session hook-config --agent grok --install     # Grok Build: writes ~/.grok/hooks/rakumux.json
rakumux session hook-config --agent antigravity --install  # Antigravity: a plugin in ~/.gemini/config/plugins/rakumux
rakumux-mcp opencode-plugin --install                  # OpenCode
rakumux-mcp pi-plugin --install                        # Pi
rakumux-mcp kimi-plugin --install                      # Kimi Code
rakumux-mcp amp-plugin --install                       # Amp
```

For details, see the [agent integrations guide](integrations/README.md).

### MCP server

The MCP server lets a coding agent drive the other sessions on your machine: list them, start
new ones, send their agents prompts, answer what they ask, wait for them to finish and read what
they wrote.

```bash
claude mcp add --scope user rakumux -- rakumux-mcp
```

For the other agents and session identity, see the [MCP guide](mcp/README.md).

## Rakumux account (optional)

Everything above works without an account.

**Sign up** free at [rakumux.com/sign-up](https://rakumux.com/sign-up), then **sign in** with `a` in Rakumux mode, or `rakumux account login`. Everything
below is then on; only acting from rakumux.com needs your browser paired.

**AI session titles** name each agent session after what it's doing. A name you give (`r`)
stays. Press `s`, or the `↻` after a hovered name, for a new title.

**Catchup** collects your agents' replies and chats from signed-in machines.

Press `f` in Rakumux or visit [Catchup on the web](https://rakumux.com/inbox).

**Pair your browser:** rakumux.com shows your sessions as soon as you sign in. To write back, start
sessions or change anything from it, pair the browser with each machine once: press `D` in Rakumux
mode (or run `rakumux devices pair`), open the link it shows in that browser, check the fingerprint
and press `y`. A machine carries out only what a paired device signed. `rakumux devices ls`, `rm` and
`log` list devices, forget one and show what was accepted or refused.

**Writing back:** you can answer an agent from rakumux.com. Rakumux types your
message into the session once the agent is waiting for you, or while it works when it's Claude
Code, Codex, OpenCode, Pi, GitHub Copilot, Grok, Kimi Code or Antigravity, which take it at their
next step or turn, and never into a permission prompt or question.

**New sessions from the web:** start a shell or any of those agents in one of a machine's folders
from rakumux.com. The machine starts it only in a folder it already lists there, and never
runs a path or command from the website.

**rtop on the web:** while you have it open on rakumux.com, each machine reports what it and its
sessions use.

**Privacy:** your machine only ever calls out to rakumux.com. Nothing calls in. Before uploading,
Rakumux masks text that looks like a key, a credential or a token. Private sessions are never
sent. Being signed in, with a device you paired, is what lets rakumux.com reach a machine's sessions:
`rakumux account logout` stops it and revokes that machine's sign-in, and **Sign out all
terminals** on [rakumux.com/account](https://rakumux.com/account) ends every machine's.

The free plan covers all of this and keeps 7 days of history; Pro keeps 90. See
[pricing](https://rakumux.com/pricing) and the [privacy policy](https://rakumux.com/privacy).

## From your phone

- **Browser:** open rakumux.com in your phone's browser for the inbox, your sessions and writing
  back.
- **SSH:** the app fits phone-width terminals. Tap a session to go in. `Ctrl-\`, or a tap on the
  `SESSION` badge, goes back to the list.
- **iPhone and Android apps:** coming soon.

## Configuration and data

- **Data:** sessions, saved output, logs and `config.json` live in `~/.rakumux`.
- **Separate instance:** set `RAKUMUX_HOME` to another directory to run a fully separate
  instance, with its own server and sessions.
- **Settings** (`,`): layout, icons, session-switching keys and your account.
- **Session names:** Rakumux names sessions with AI if you provide your own Anthropic or OpenAI
  key, through `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `config.json`.
- **Logs:** `rakumux daemon logs` shows the server's log.
- **Usage statistics (opt-in):** Rakumux asks once in an interactive terminal whether to share anonymous usage counts (screens, allow-listed feature/action counts, and agent buckets — never terminal output, prompts, commands, session names, paths, or keys). It stays off until you opt in, and honors `DO_NOT_TRACK=1`, `RAKUMUX_USAGE_STATS=0`, and `CI`. Change or inspect it anytime in Settings (`,`) or with `rakumux usage-stats on|off|status|show`.

## Build from source

You need stable Rust, a C compiler and bash. SQLite is bundled.

```bash
git clone https://github.com/humanunsupervised/rakumux.git
cd rakumux
./build.sh       # release build of all four binaries
./rakumux.sh     # run from the checkout
```

To try it without touching your real sessions:

```bash
RAKUMUX_HOME=$(mktemp -d) ./rakumux.sh
```

After rebuilding:

- press `R` to reload the UI;
- press `S` to restart the server in place. Your sessions keep running.

To run the tests:

```bash
cd tui
cargo test --workspace --locked
```

Read [CONTRIBUTING.md](CONTRIBUTING.md) for the full checks, and [AGENTS.md](AGENTS.md) for the
architecture.

## More

- [Documentation](https://docs.rakumux.com): guides to every feature, the CLI and the account
- [Installation guide](install/INSTALL.md): tarballs, upgrading, uninstalling, troubleshooting
- [Agent integrations](integrations/README.md): hooks, status, worktrees
- [MCP server](mcp/README.md): tools for coding agents
- [HTTP API](api/README.md): local automation and remote access
- [Security](SECURITY.md): reporting a vulnerability privately

## License

Copyright 2024–2026 Antonio de Perio and Human Unsupervised Pty Ltd.

Rakumux is licensed under [Apache-2.0](LICENSE). Dependencies keep their own licenses, and binary
releases include `THIRD_PARTY_NOTICES`. The license grants no rights to Rakumux trademarks.

The mobile app is maintained separately in `humanunsupervised/rakumux-mobile`. Its source is not
part of this repository or its license grant.
