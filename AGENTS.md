# Rakumux: Terminal Sessions for Coding Agents

Rakumux is a terminal-first manager for long-running terminal sessions, built for running coding
agents (Claude Code, Codex, OpenCode, Pi, …) side by side. A **session** is a folder plus a
terminal. One per-user daemon, **`rakumux-ptyd`**, owns every session; the **`rakumux`** TUI and
CLI are clients of it, and so is **`rakumux-api`**, a local HTTP API that the **`rakumux-mcp`**
server uses to let coding agents drive sessions. Source: `humanunsupervised/rakumux`;
website: <https://rakumux.com>; docs: <https://docs.rakumux.com>. The core is licensed under
Apache-2.0 (`LICENSE`).
The mobile app is maintained separately in `humanunsupervised/rakumux-mobile` and is not included
in this repository's license grant. Public preparation and release checks: `PUBLISHING.md`.

Hosted account, AI and billing implementation is proprietary and belongs only in
private `humanunsupervised/rakumux-cloud`, outside this repository. Public `landing/`
remains static marketing. The native app, local `rakumux-api` / MCP, local orchestration
and canonical wire schemas stay public. Do not add cloud implementation as a nested
folder, branch import, submodule or release asset here. Existing Apache-2.0 marketing
and contract code retains its license when copied privately. Run
`node tests/public-source-boundary.mjs` before source publication; it is not a complete
secret/history audit. See `PUBLISHING.md` for that release boundary.

## Speculative edge cases (read first)

- Before adding complexity for a speculative or vanishingly unlikely race or security edge case, explain the concrete failure mode, likelihood, and complexity cost to the user and get their buy-in. Do not silently expand scope for theoretical robustness.

## Design principles (read first)

- Cut taglines, helper text and secondary labels. If a screen needs them to make sense, fix the layout.
- Make the best decision that will elevate all three: the user experience (UX), developer experience (DX), and agent experience (AX) always, without breaking anything.

## Architectural requirements

1. **One server, many clients.** Exactly one `rakumux-ptyd` per user owns every session's
   terminal and the session registry. Any number of TUIs, CLI calls and agents connect at the same
   time. Several TUIs may watch the same session; at most one is its controller. No client is
   special and no client may assume it is the only one; closing every TUI leaves all sessions
   running.
2. **No git operations.** No worktree creation, git status, merge helpers or env-copy, and no
   `rakumux-cli`; the product never runs `git`. The one exception is read-only **git context**:
   the daemon reads `.git` files to show a session's branch, linked worktree and repository
   name (`ptyd/src/git.rs`), and to let a heartbeat run's session start one in a linked worktree
   of its folder's repository (`git::repository`): regular files only, opened without waiting, and never a `.git`
   (or the git dir it names) another user owns, as git does. Users run git inside a session like any other program. The one
   env-copy is your Sprite's: a folder's `.env` files go to it only when the user says so,
   once per folder (component 11), and the clone that takes them is typed for the user to run.
3. **Sessions belong to folders.** A folder is a directory (canonical path; the wire calls it a
   scope, `ScopeRoot`, and keeps `project_*` requests and `ProjectView`). Every session belongs to
   the folder it was started in, and its cwd must be inside it when created. The TUI shows the
   sessions of all folders by default, live (sessions in a new folder appear as they start), and
   narrows them with a folder filter (one folder or several; not saved); the CLI defaults to the
   current folder (`--folder`, `--all`). Agents (session callers) list their own folder unless
   they name another (or `all`), and may drive any other session (see "Permissions").
   See `tui/src/app/folders.rs` and `api/README.md`.
4. **The daemon owns the session API.** Registry, scope confinement, identity, permissions, waits,
   lifecycle and audit live in the daemon. TUI and CLI are thin clients of
   `session_core::client::SessionApi`.
5. **No shell services layer.** All logic is Rust. Shell scripts only launch the binaries, set the
   terminal title, check for updates and build. Runtime dependencies: none besides Rakumux's own
   binaries and bash (no `git`, `tmux`, `jq` or `python3`).
6. **Contracts first.** The crates' public types and traits (below) are the architecture. Change
   them only additively, and keep the wire protocol backwards compatible.

## Architecture approach: DDD + Clean Architecture

- **Domain language**: session, folder (scope), terminal, attachment (controller / observer),
  status (live / exited / dead), lifecycle (working / blocked / done / idle), report, caller (user /
  session), revive, resume, pin, git context. Use these words in code, docs and UI.
- **Domain**: `session_core::model` and `ids` (pure data, serde, no I/O beyond path
  canonicalisation).
- **Application**: the daemon's control layer (`ptyd/src/control`, behind `control_api::Control`)
  implements the use cases (create, rename, kill, delete, revive, report, read, wait, send, submit,
  touch) and the policy. Clients orchestrate UI and call `SessionApi`; they hold no business rules
  about sessions.
- **Infrastructure**: PTYs and emulators (`ptyd/src/terminal`, behind `host::TerminalHost`), the
  SQLite registry, scrollback files (`persist`), process inspection (`procinfo`), the socket server
  and framing (`server`, `session_core::frame`), the client transport (`session_core::client::Client`).
- **Dependency direction**: `tui` → `session-core` + `vt`; `ptyd` → `session-core` + `vt`;
  `api` → `session-core`; `mcp` → `api` (its `discovery` and `dto` modules) + `session-core`;
  `session-core` and `vt` depend on no Rakumux crate. `tui`, `api` and `mcp` never depend on
  `ptyd`; `mcp` talks to the daemon only through the HTTP API. In the daemon,
  `server` → `Control` → `TerminalHost`; `terminal` knows nothing about scopes, callers or policy.
- The UI never opens the socket itself, never reads the registry and never touches a PTY.
- A session's git context follows its running agent's self-reported working directory when
  available, otherwise its terminal cwd. Reports never change its scope or registry cwd.
- Name modules by capability (`naming`, `terminal_view`, `layout`, `help`, `control`, `persist`), not
  by transport.
- Make invalid states hard to represent, return explicit errors (`ApiError` with an `ErrorCode`),
  and avoid silent fallbacks. No `unwrap()`/`expect()` on daemon request paths.

## Components

1. **`rakumux.sh`**: launcher and primary entry point. Sources `shell/gwr_load.sh`, handles
   `-h/--help` and `--check-updates`, resolves the `tui` and `rakumux-ptyd` binaries
   (`GW_TUI_BIN`, `GW_PTYD_BIN` overrides), exports `RAKUMUX_BIN`, sets the terminal title, starts
   a silent background update check, then `exec tui --ptyd-path <path> "$@"`.
2. **`tui` binary** (`tui/src`, installed as `rakumux`): `main.rs` first calls `cli::dispatch`; a
   recognised subcommand runs and exits, otherwise the TUI starts.
3. **`rakumux-ptyd`** (`tui/crates/ptyd`): the daemon. One per user (per Rakumux home): every
   client finds the running one through `~/.rakumux/run/service.json`, whatever the login (SSH,
   mosh, a phone), and user clients spawn it only when none runs (detached: stdio on `/dev/null`,
   `setsid`); it stays up with zero clients. It **restarts in place** (`daemon_restart`, SIGUSR2):
   it `exec`s the new binary in the same process and hands over the PTYs, screens, tokens and
   socket, so running programs keep running (`ptyd/src/handoff.rs`). When programs can't survive
   (a crash, a reboot), the next start revives the sessions that were running, each with its resume
   command (`integrations/recovery.rs`; see "Recovery" below).
4. **`session-core`** (`tui/crates/session-core`, lib `session_core`): the shared contract: model,
   protocol, frame codec, ids, filesystem layout, and the blocking client.
5. **`vt`** (`tui/crates/vt`): terminal emulation on `vt100`, shared by daemon (responding emulator
   that answers terminal queries, the Program Status Protocol's `OSC 7501;?` among them) and TUI
   (passive mirror), plus key/mouse/paste encoders.
6. **`shell/`**: launcher helpers (`gwr_*.sh`, `gwr/check-updates.sh`), build helpers (`build/`),
   `rakumux-local.sh` for running a local checkout, and `rakumux-command-hook.sh` (command
   history for AI naming).
7. **`install/`**: release and distribution (npm package, Homebrew formula, release notes and
   keys); the scripts that build and publish releases are in `release-scripts/`.
8. **`rakumux-api`** (`api/`, workspace member through `package.workspace = "../tui"`): HTTP/1.1
   and JSON on 127.0.0.1, a thin adapter over `session_core::client` (contract:
   `api/openapi.yaml`). Routes `/v1/health`, `/v1/folders`, `/v1/sessions[/{id}[/content]]`
   (`?all=true`: every folder; the sessions heartbeat runs started left out, but for that run's
   own callers, unless `run_sessions=true` or an exact `name`), `POST /v1/sessions/{id}/revive|kill`, `POST
   /v1/sessions/{id}/input|submit|wait` (keys and text; a paste then Enter, refused while its
   agent asks something; until it settles), `DELETE /v1/sessions/{id}`, the heartbeats
   (`GET|POST /v1/heartbeats`, `GET|PATCH|DELETE /v1/heartbeats/{id}`, `POST
   /v1/heartbeats/{id}/run|enable|pause`; `api/src/heartbeats.rs`; ids `hb_…`; a body's
   `by_agent` makes it an agent's: on at once when complete and enabled, else waiting for that
   agent's update to complete it), the workspaces (`GET|POST /v1/workspaces` with each one's
   session count, `PATCH|DELETE /v1/workspaces/{id or name}`; `api/src/workspaces.rs`; ids
   `ws_…`; a session's `workspace {id, name}`, `GET /v1/sessions?workspace=<id, name or none>`,
   `PATCH /v1/sessions/{id}` with `workspace` (or `null`) moves it), and the WebSockets `GET /v1/events` (session events) and `GET /v1/sessions/{id}/attach` (the
   live terminal: checkpoint, then output as binary frames; input and resize/promote/demote/fit
   back; `api/src/streams.rs`, tokio-tungstenite over a hyper upgrade). It says `folder` (a
   session's folder: the daemon's `scope`) and still accepts the deprecated `/v1/projects` and
   `project` names, returning `project` next to `folder`. Writes `api.json` (url, token, pid,
   version, `remote_urls`) while it runs; on loopback: bearer token, loopback `Host`, no browser
   `Origin`; `X-Rakumux-Session-Id`/`-Token` make it act as that session. **Remote access**
   (`api/src/remote.rs`): while `remote.json` is enabled it adds a remote
   listener on every Tailscale address of the machine (`session_core::tailscale::addresses`: in
   `100.64.0.0/10` or `fd7a:115c:a1e0::/48` **and** on Tailscale's own interface, `tailscale*`, or
   listed by `tailscale status`; the ranges alone also catch ISP carrier-grade NAT and other VPNs) at
   `remote.json`'s port (7337), or on `listen` / `--remote-listen ADDR:PORT` instead; there the
   bearer is the remote token, `Host` isn't checked, `Origin` is allowed, identity headers are
   refused and the caller is the user. The remote listener also serves `GET /v1/daemon`: the
   daemon's own protocol over a WebSocket (a `hello_ok` text message, then frames as binary
   messages), which another machine's daemon uses to reach this one (component 11); its hello
   names the client `machine` (`MACHINE_CLIENT`), so the daemon answers it about this
   machine's own sessions only. Runs in the foreground or with `--detach`; a user client of
   the daemon (spawns it on demand), one API per Rakumux home. See `api/README.md`.
9. **`rakumux-mcp`** (`mcp/`): MCP server on stdio for coding agents, built on `rmcp` (exact
   pinned, confined to `mcp/src/server.rs`). Tools: `list_heartbeats`, `create_heartbeat`,
   `update_heartbeat` and `run_heartbeat` (always `by_agent`, and `create_heartbeat` `enabled`:
   what an agent makes is on at once, its changes never pause one, one the user paused stays
   paused, and it runs any one, whoever the API caller is), `list_folders`, `list_sessions`
   (`all_folders`, `run_sessions`, `workspace`: one's, or `none`), `get_session` (both show each
   session's workspace), `create_session`, `read_session`, `rename_session`, the workspaces
   (`list_workspaces`, `create_workspace`, `rename_workspace`, `delete_workspace`: its sessions
   go to none, `move_sessions_to_workspace`: up to 100 sessions, any of this machine's, into one
   or `none`, each with its own result), and to
   **drive** a session: `send_prompt` (`POST …/submit`: a paste, then Enter; refused, typing
   nothing, while its agent asks something or isn't at its prompt yet, `refuse_if_blocked`, or
   while the user typed there in the last 5 s), `send_keys` (`…/input`: keys, then text),
   `wait_for_session` (`…/wait`: `settled` by default, at most 600 s a call), `kill_session`,
   `revive_session` and `delete_session` (into the session history; any session of this machine
   but the caller's own, by id in any folder); a `folder` argument (alias `project`, deprecated) narrows names or places
   new sessions, and a name without one is looked up in every folder. Finds the API through
   `api.json` and starts `rakumux-api --detach` when needed; forwards `RAKUMUX_SESSION_ID`/
   `RAKUMUX_SESSION_TOKEN` as identity headers (with only one of them, an agent that strips
   `*TOKEN*` variables or forwards only those it's told, it refuses every call rather than act as
   the user: `EnvIdentity::Incomplete`); returns terminal text sanitized, capped and inside
   a nonce-delimited untrusted block. See `mcp/README.md`.
10. **Account and AI session titles** (`tui/crates/sensagent`, `tui/src/account.rs`): a
   per-home service, the hidden `rakumux status-service` (`rakumux_sensagent::service::serve`),
   holds the Rakumux account (Clerk OAuth device sign-in, credentials under
   `~/.rakumux/sensagent/credentials`), follows the daemon's sessions as a user client and asks
   `https://rakumux.com/api/v1/ai/session-status?title=1` for a short title and description of
   each live session (contract `contracts/session-status/`; descriptions cached in
   `~/.rakumux/sensagent/status/status.sqlite3`). It is started detached (`setsid`)
   on demand: by `rakumux account login` or the TUI's sign-in, or when the home has a saved
   account; it then runs until SIGTERM. Clients talk to it over a private Unix socket
   (`rakumux_sensagent::owner`). It shares sessions only while the account's AI session titles
   are on (`ai_session_summaries` in `GET /api/v1/features`, read every 2 minutes; rakumux.com
   answers on for every signed-in account): then it consents for the folders of live sessions
   (never private ones), and off it stops. **One
   automatic title per chat**: each chat of an agent whose turns the daemon follows
   (`session_turn`) titles its session once, as soon as it has its first prompt, of that
   prompt, however long the agent ran before (never of its empty screen), replacing the AI
   title the session had; a chat's later turns get none. A session with no title yet running
   any other program (anything in its foreground but a shell: `sleep`, `npm`, `htop`) is
   titled once that has run 1 s (`APP_RUNNING`), of its screen, where the command that started
   it shows; a program that ends or changes sooner starts the second again
   (`RefreshScheduler::plan`; `sessions.ai_summary.every_messages` is read and no longer
   used).
   After that only when asked: `OwnerRequest::Summarize` (the ↻
   after a hovered session's name, or `s`), which always applies; a title asked for and made
   counts as its chat's, so none comes by itself in that chat after it. A first automatic
   attempt that won't be tried again (its input can't be sent or holds nothing to describe, or
   the policy declined it) counts too. The AI description comes with the title, so it is made
   as often. **A title is made from the latest prompt** and what the
   agent wrote since (the newest 10 messages while it works, as many as fit once it finished),
   or the prompt alone while it has written nothing yet; never from an earlier turn's messages,
   never the screen (only for other programs, whose turns the daemon doesn't follow). A
   followed turn is one source from its prompt to the next (`source/tracker.rs`, `Facts::same`):
   its messages and lifecycle moving on while a title is made don't discard it; a new prompt
   (or chat) does, and one asked for is then made again of the new prompt
   (`RefreshScheduler::finished`). Which chats had their title is kept in
   `sensagent/status/titled-chats.json` (0600; per session, the agents' conversation ids it and
   titles asked for were made in, `""` without one, which a restart keeps), so neither a restarted service nor a daemon restarted in place
   titles them again; a session's newest 16 chats and the 256 most recently titled sessions
   are kept, a session the daemon deleted (a `removed` event, or missing from the full list,
   dead sessions included, read at each (re)subscribe) is forgotten, and turning sharing off or
   signing out clears it, as it always made every session's title due again: signed in again,
   a session gets one more automatic title (as soon as its agent has a prompt, or its program
   has run 1 s), which renames it only while its name is still the generated one or the
   title the service last gave it. Nothing refreshes on
   a timer. **The title names the session** (`refresh/titles.rs`): a worker renames it through
   the daemon (`session_rename`, as the user) only while its name is the generated one
   (`auto_named`) or exactly the title the service last gave it (kept per session in
   `sensagent/status/titles.json`, 0600), so once the user renames it (`r`, `rakumux rename`,
   the API or MCP) automatic titles leave it alone; one asked for always applies, and the
   session counts as AI-titled again. A title another session of the folder has gets ` 2`,
   ` 3`, … (names are unique within a folder). A service answer without `title` renames
   nothing. Settings → Account signs in (a code, link and QR code); while a title is being made
   a spinner sits right after the session's name; `rakumux account status` says who is signed
   in and each live session's AI description. **No switches**: AI session titles, the agent
   feed, replies and new sessions from rakumux.com, and rtop there are on for every signed-in
   account, Free or Pro; being signed in is the gate. The TUI has no switch for them; the
   service still takes `OwnerRequest::SetFeatures` from an older TUI and sends it as
   `PATCH /api/v1/features`, which rakumux.com accepts and ignores. Its stderr, static failure codes only, goes to
   `~/.rakumux/logs/status-service.log`. Clerk has no custom scopes, so production names
   `profile` as the AI status scope (`DeviceAuthConfig::with_status_scope`), matching the
   website's check. Clerk's access tokens last 24 hours: the service renews them with the
   refresh token once a fifth of the lifetime is left (`refresh/renewal.rs`), and a restore
   renews one that expired meanwhile. **Signing out** (Settings → Account, `rakumux account
   logout`; `OwnerRequest::SignOutAndRevoke` → `SignedOut {revocation}`, an older client's
   `SignOut` → `Done`) removes the credentials first, then revokes the sign-in's refresh token
   (and its access token, where Clerk can) at Clerk's advertised revocation endpoint, as the
   public client, on the asking connection's thread (`AccountService::revoke_signed_out`,
   `ClerkDeviceClient::revoke`, 8 s a request): signed out here whatever Clerk says, and the
   TUI and CLI say when it couldn't revoke. Clerk's JWT access tokens can't be revoked, so
   rakumux.com also refuses them after **Sign out all terminals** on its Account page (a token
   issued before it) or the account's deletion: a 401 with `X-Rakumux-Signed-Out` (contract
   `contracts/feed/`, "Ending a sign-in"). A features read refused so signs this machine out
   the same way and revokes its sign-in on a thread of its own (`signed_out_by_account`), so a
   copy of its refresh token elsewhere stops working too. An enrolled machine's credential is
   never sent to Clerk; `rakumux sprite disconnect` revokes it. A client that finds a service from an older release
   asks it to stop (`Shutdown`) and starts its own; a newer one is used as it is. Every wait before
   retrying a request to rakumux.com (a backoff, a `Retry-After`) is spread at random up to half
   again, never shortened (`jitter.rs`), so machines that failed together (a deploy) don't retry
   together. Overrides for development: `RAKUMUX_CLERK_ISSUER`,
   `RAKUMUX_CLERK_CLIENT_ID`, `RAKUMUX_CLERK_DEVICE_PAGE`, `RAKUMUX_CLOUD_ORIGIN`, and
   `RAKUMUX_CLOUD_CA` (a PEM file of certificates trusted for that origin besides the public
   roots, for a local rakumux.com; ignored for rakumux.com and its subdomains).
   **Agent feed** (`rakumux_sensagent::feed`, contract `contracts/feed/`): while the account's
   feed is on (`feed` in the same features read), the service has the daemon capture
   replies (`reply_capture`), takes them from its `replies` subscription (and `reply_list` after
   reconnecting or starting late), leaves out private sessions and agents rakumux.com doesn't
   take (the feed contract's agent list, `feed/agents.rs`: `claude-code`, `codex`, `opencode`,
   `copilot`, `cursor-agent`, `pi`, `grok`, `kimi`, `droid`, `amp`, `antigravity`; never queued, so one can't
   hold back a batch; the same goes for chats, and the session list names such a session's
   `program`), masks keys, credential assignments, URLs' passwords and tokens (`cloud/context.rs`: services' key formats, AWS, Slack, Google, Hugging Face and npm among them, and upper-case variables named for a secret, `DB_PASS`), and uploads them with the session's name, folder name and git
   branch (`POST /api/v1/feed/entries`, batches of up to 50,
   idempotent on the reply id). It reads the account's feed back (`GET /api/v1/feed?after=SEQ`;
   entries carry their turn's `prompt`, and every page the account's prompts still waiting for
   answers, `open`, kept whole and passed to TUIs when they change; asked with `subagents=1`, the
   newest five come with the subagents their turn started, `OpenSubagent`: label, times and how
   each one's call ended) every 10 s while a TUI shows it (an owner `feed` request in the last 30 s; one marked
   `background`, from a TUI that only keeps the feed to count what's new, doesn't count), else
   every 2 minutes. Cache (the newest 500) and upload queue are memory only; the TUI asks the
   owner for the entries changed since its revision (`OwnerRequest::Feed`). Signing out (or the
   features read saying the feed is off) empties both. **Whole chats** (`feed/chats.rs`,
   `ChatSync`): while the feed is on, each live, non-private session's agent conversation is read from the daemon
   (`session_transcript`) after where it was last uploaded, at most every 5 s while it changes
   (every second while the replies read asks for 1 s: rakumux.com open, a reply waiting here, or
   the half minute after reply activity; `ReplySync::watched`),
   its texts cleaned (escape sequences and controls removed, keys, credential assignments, URLs' passwords and
   tokens masked) and uploaded as messages (`POST /api/v1/feed/messages`, ≤ 100 and ~2 MiB a
   request); where each session's chat is up to is kept in `sensagent/status/chats.json`
   (0600), so a restart carries on. Once a `sessions-stored` answer `accepts` `subagents`, chats
   are read with their subagents' messages (`session_transcript`'s `subagents`), each marked
   with its subagent (id, the call that started it, a label cleaned and masked as the text is),
   so rakumux.com shows them under that call. Entries carry their turn's last `position`. The TUI reads an
   entry's whole turn with `OwnerRequest::FeedTurn {entry, after?}` (`GET /api/v1/feed/turn`),
   each part cut to what a reply read whole shows and the answer within one owner message (`next`
   continues).
   **Replies and threads** (`feed/replies.rs`, `ReplySync`): the user
   writes back to any entry with a conversation id, on rakumux.com or in a TUI (`r` in the
   feed: `OwnerRequest::FeedReply {entry, text, id}` → `POST /api/v1/feed/replies`, ≤ 8 KiB, no
   controls; `id` is the reply's ULID, made by the TUI and sent again with the same text after a
   failure, and rakumux.com answers a repeated id with the reply it stored, so one stored before
   its answer was lost isn't stored, or typed in, twice). Replies being typed in and those
   written in a TUI have a worker of their own (`rakumux-status-reply`), apart from the two that
   fetch files, make AI titles and upload chats, so a TUI's write doesn't wait behind them past
   the 30 s it waits for its answer; reading rakumux.com (the replies read and every request it
   brings), the reports of what was done, pairing, the realtime token and rtop's readings have
   another (`rakumux-status-poll`), so a slow rakumux.com answering titles or uploads never holds
   them back. While the feed is on the service reads the account's replies as they change
   (`GET /api/v1/feed/replies?after=SEQ&machine=NAME`, as soon as the answer's `poll_ms` says:
   every second while a reply this machine hasn't read yet waits for it or the user has the
   website open, and for
   30 s after the account's last reply activity (a reply or session message written anywhere, or
   one reported delivered or failed), then 2, 4 and 8 s as the quiet time doubles, up to 15 s
   after 4 minutes; within 1–60 s; every 5 s from a rakumux.com that doesn't say; while its
   realtime connection is open, when poked, and otherwise once a minute unless that pace is 1 s:
   **pokes**, `feed/poke.rs`: `GET /api/v1/feed/realtime` gives a `wss://` URL and a token for
   this machine, a thread of its own (`rakumux-status-poke`) holds the WebSocket (rustls,
   tungstenite; the token as its bearer, a `ping` every 30 s, gone when silent 90 s, made again
   after 11–13 h (a random point) or when closed, backing off 1 s to a minute and up to 10 s
   more at random after a close; a cloud answering 404 offers none and is asked again in half an
   hour), and a `poke` makes `ReplySync` read at once) and types each
   pending one addressed to
   this machine into the entry's session with `session_submit` (a bracketed paste, then
   Enter; the same for Claude Code, Codex, OpenCode, Pi, GitHub Copilot, Cursor, Grok Build,
   Kimi Code, Droid, Amp and Antigravity CLI, which have no API for a running interactive session (Amp's plugin
   isn't asked to add a message)), only while it's live, not private, shows the entry's conversation
   (`agent_turn.conversation_id`) and its agent waits (`idle`/`done`; `working`, `blocked` or an
   unknown chat waits, the cloud expires a reply after an hour; `working` doesn't for an agent
   that takes what's typed during a turn: **mid-turn**, below), not while someone typed
   in that session in the last 10 s (`session_submit`'s `quiet_ms`, so it isn't added to what
   they're writing; tried again 2 s later), and only while the program its view showed in the
   foreground still is (`expect_foreground`, read again by the daemon; refused when its agent
   just exited to the shell, and looked at again 2 s later), and never into an agent that asks
   something (`refuse_if_blocked`: the daemon refuses with `session_blocked` while its
   lifecycle, or detection on its screen read then, says `blocked`, tried again 2 s later; or
   isn't at its prompt yet: the same refusal while detection reads no prompt on the screen of an
   agent whose screen has one to show, `detect::knows_its_prompt`, though its hooks may say idle,
   as Claude Code's SessionStart does before it draws anything; and it
   holds back the Enter if a permission prompt, question or menu opened after the paste, so the
   Enter never answers one: the text stays in the input box and the reply fails `not_taken`
   unless the agent takes it later; a daemon without `session.submit.blocked` submits anyway,
   so replies go in mid-turn only to a daemon that announces it, below). A session takes its
   replies and session messages one at a time, in rakumux.com's order (`seq`; a later one waits
   behind an earlier one that waits; one written in this machine's TUI waits for a read that
   reaches it, made at once, at
   most 5 s, so one written before it on rakumux.com and not read here yet goes first): each is
   `delivered` once its chat shows it as a new prompt (a new `agent_turn` whose
   `user_prompt`'s letters and digits begin the reply's, or hold its first 32: typed after a
   draft on the same line; without a `user_prompt`, from an older daemon, any new turn in its
   chat; Claude Code logs what's typed while a turn runs as a `queued_command` attachment once
   it takes it, which the daemon reads as a prompt too, and a paste of several lines, a reply
   with files among them, as a `<pasted_content id="…">` block, read as what was typed), also
   when it had no chat before (an agent just started: one of the feed's agents, whose turns a
   daemon with `session.submit.blocked` follows, `follows_turns`; its being busy as it starts
   proves nothing), or, for an agent whose turns the daemon doesn't follow (any other, or every
   agent of a daemon without `session.submit.blocked`, which followed only Claude Code, Codex
   and OpenCode), once seen `working`/`blocked`
   (a view still showing it waiting proves nothing, as the lifecycle lags); with no new prompt
   within 30 s, or another one, it fails `not_taken` (its Enter lost, it went into a menu, or a
   draft on a line of its own went first: it may still be in the input box); the next goes in
   once the agent waits again (after being seen busy, or 5 s on), or, for a mid-turn agent
   (below), once it was taken and the agent works on. Typed in but its session
   ended or chat changed first, it fails. **Mid-turn** (`QUEUES_INPUT` in `feed/replies.rs`,
   the one list, by the daemon's agent names: Claude Code, Codex, OpenCode, Pi, GitHub Copilot,
   Grok Build, Kimi Code and Antigravity CLI, whose input box stays open while they work, Enter
   there queuing the text, or steering it in, for the next step (Pi once the response and tool
   calls under way are done; Copilot between tool steps, a shell command then going on in the
   background; Grok and Kimi as the next turn's prompt once the turn ends; Antigravity at its
   next step), and whose chat logs it as a
   prompt once taken, each checked end to end with the real agent; any other agent, and one
   whose turns the daemon doesn't follow, gets replies only while it waits): a reply goes in while such an
   agent is `working` too, never while it's `blocked` (a permission prompt, question or menu
   would take the text as its answer), with the same quiet, foreground, chat and one-at-a-time
   rules, and only while the daemon announces `session.submit.blocked` (`DaemonFeatures`, read
   at each (re)subscribe from `SessionApi::daemon_capabilities`, which is the latest hello's, so
   a daemon restarted since counts): a prompt can open between the view and the keystrokes, and
   a daemon without that guard (one `U` left running) would type the reply into it and then the
   Enter that picks its highlighted option. With such a daemon replies to an agent at work wait
   for it to wait, as before mid-turn, and the TUI offers the restart in place (`S`). It's
   `delivered` once its chat shows it as a new prompt, at the agent's next step
   minutes on maybe, or as the next turn's prompt when the turn ends first; it fails
   `not_taken` only once the agent has waited (`idle`/`done`, or left) 30 s without taking it,
   being seen busy again starting that over. A session's next reply waits only for that take,
   not for the agent to wait again: an agent kept at work (background subagents, one turn after
   another) takes each in turn, never more than one going in at a time, and never while it's
   `blocked`. The one before is still followed until the agent waits again, which ends its
   turn for its answer.
   What's typed in survives a restart of the service (`feed/replies/kept.rs`,
   `sensagent/status/replies.json`, 0600): the ids it typed in or decided (marked before the
   daemon is asked, so a reply goes in at most once), those handed to the daemon and not yet
   decided with where each went (`typed_into`: session, the agent's turn and chat then, typed
   mid-turn or not), and the reports rakumux.com hasn't taken (kept while the feed is off too).
   The next start follows a reply handed to the daemon again once a read brings it still
   pending: `delivered` when its agent took it (meanwhile too), else `not_taken` by the usual
   rule, its session taking nothing else until then, so a restart never puts a second reply
   beside one still in the agent's queue; one no read brings as pending any more (expired) is
   dropped, and one an older release kept without `typed_into` is reported `delivered` at
   once as before. The agent's answer to a reply is its reply that
   finished after the reply was typed in (typed mid-turn: after the agent took it, so the
   turn it was typed into, ending first, doesn't answer it; that turn keeps its own reply as a
   feed entry of its own, which the daemon captures even when the reply starts the next turn
   at once, said before the take), and by the end of that reply's
   turn: so replies typed in one after another each get theirs, and one whose turn ended
   without an answer (interrupted, an API error) never takes a later one. Of several an agent
   took within one turn (steered in between its steps), the turn's answer goes to the last one
   taken before it was said, and the others get none (`reply_to` names one reply); no answer
   goes to a reply taken after it was said.
   It reports `delivered` or `failed` with why (`session_gone`, `conversation_changed`,
   `private`, `refused`, `attachment_unavailable`, `not_taken`, `question_gone`; `not_accepted`
   stays in the contract for older releases, which send it while their own setting is off;
   `POST /api/v1/feed/replies/status`). **Answers to questions** (`feed/replies.rs`,
   `ReplySync::answer_next`): while the daemon says `session.answer` (read at each connect), the
   session list says `capabilities: ["question_answers"]` and replies are read with
   `question_answers=1`, so rakumux.com sends this machine the answers the user picks there for
   the question an agent asks in its own dialog (Claude Code's `AskUserQuestion`; GitHub
   Copilot's `ask_user`, Droid's `AskUser`, OpenCode's `question`, Grok Build's
   `ask_user_question`, Kimi Code's `AskUserQuestion` and Antigravity CLI's `ask_question` only
   while the daemon also says
   `session.answer.<agent>` for that agent, and the list then says `question_answers.<agent>`:
   `wire::AGENT_ANSWERS`, so a release that answers fewer agents is never sent one it can't
   give; 0.1.39, which said `question_answers` alone for Copilot and Droid too, gets none of
   theirs): a session
   message with `answer` (`{call_id, answers: [{question, choices?, text?}]}`), in a chat. One is
   given to the daemon (`session_answer`, the 10 s `quiet_ms` of a reply), one at a time, while
   its session is live, not private, shows that chat and its agent asks something (`blocked`);
   a session asking nothing for 10 s after it's read is asked all the same, and the daemon says
   whether the question is still open. Never typed as text, never to a daemon without the op
   (it stays pending until rakumux.com expires it). It doesn't wait behind replies (which wait
   while the agent asks something), and the session's replies wait while one is being given. It's
   marked handled before the daemon is asked (`replies.json`'s `answering`; a restart meanwhile
   reports it `not_taken`, as whether the dialog took it isn't known), and reported `delivered`
   once the daemon answers `ok`, or failed: `question_gone` (nothing was typed: answered or
   dismissed in the session first, another question asked, its dialog not on screen),
   `not_taken` (keys went in but the dialog didn't take them as given), `session_gone`,
   `private`, `conversation_changed` or `refused`; the daemon refusing because someone typed
   there holds it 2 s, as a reply. No reply names it (`reply_to`). **Picks of a prompt's
   option** (`ReplySync::answer_next` too): while the daemon says `session.choose`, the session
   list says `choice_answers` and, to a cloud whose `sessions-stored` `accepts` `choices`, carries
   each live, asking session's prompt with numbered options (`choice`: Claude Code's prompts for
   permission and its plan to approve, from `TerminalView::choice`, its detail masked as chat
   text is), and replies are read with `choice_answers=1`: a session message with `choice`
   (`{key, option}`) is given to the daemon (`session_choose`, the 10 s `quiet_ms`) one at a time
   with answers, while its session is live, not private and its agent asks something (any chat),
   or asking nothing for 10 s, for the daemon to say whether the prompt is still there; reported
   as an answer is (`delivered`, `question_gone`, `not_taken`, …). **Files attached** on rakumux.com (`attachments`, at
   most 5 of 4 MiB each; `feed/uploads.rs`): once a reply could otherwise be typed in, the
   service fetches its files one at a time (`GET /api/v1/feed/replies/attachments/{id}`, the
   body read as bytes up to its declared `size`, 60 s a file), each once, into
   `uploads/<reply id>/` under the name the reply gives (re-checked; `name (2).ext` for one
   taken ignoring case; directories 0700, files 0600, created fresh, never through a symlink),
   then types the text, a blank line and each file's absolute path on its own line. A 404 or a
   body of another length fails the reply `attachment_unavailable` (shown as "its files
   couldn't be fetched"), typing nothing; a network error, 429 or 5xx keeps it pending and
   tries again with backoff; the text never goes in without its files. A reply that won't be
   typed in has its files removed; typed in, they're kept 7 days (cleaned at the service's
   start and daily). Replies with files reach this machine only because its session list says
   `capabilities: ["reply_attachments"]`. A reply is typed in wherever it was written: on
   rakumux.com, on another machine or in this machine's TUI (older releases typed one from
   elsewhere only while their `sessions.remote_replies` was on; that key is now ignored and
   dropped from `config.json`). **This machine** goes by a name and an id it keeps
   (`feed/machine.rs`, `sensagent/machine.json`, 0600): the hostname when the file was made
   (a hostname that changes later leaves it), and a ULID sent with every feed request
   (`X-Rakumux-Machine-Id`). The first of the account's machines to send its session list under
   a name holds it; rakumux.com refuses another id using it (`machine_taken`), and that machine
   takes the name with a few characters of its id after it (`studio-6m8b`), at most every 20 s.
   Replies are read only once rakumux.com took a session list under the name
   (`SessionSync::confirmed`), and TUIs take the name from the service (`FeedPage.machine`).
   A **session message** (written
   on rakumux.com, or in a TUI on a prompt still waiting for its answer in a new chat, to a
   session with no answer to reply to: `OwnerRequest::SessionMessage {machine, session, text, id}`
   → `POST /api/v1/feed/replies` with `session` in place of `entry`; a reply without `entry` or
   `thread`, read with `session_messages=1` so older machines never get one) is typed once an agent runs
   there and waits (or works, mid-turn), whatever chat it shows, never into a session without an agent
   nor into one still starting (a new session's first prompt waits for its agent's prompt on
   screen, as `refuse_if_blocked` above); it never
   reaches TUIs, and the agent's next reply answers it. The agent's next reply in that
   session and conversation is uploaded with `reply_to`, and the cloud links it (`response`,
   `thread`). Pages to TUIs carry the replies (`FeedPage.replies`), and a reply read whole in
   the TUI's feed shows its thread under its turn.
   **Session list** (`feed/sessions.rs`, `SessionSync`): while the feed is on the service
   uploads the machine's whole list of sessions (`POST /api/v1/feed/sessions`, at most 200, never
   private or dead ones): what the TUI's Status, Repos and Agent tabs group by (name, folder
   name, branch, agent, or without a named one the `program` the Agent tab files it under (its
   `AppKey`, never a shell), `status`, `lifecycle`, activity `phase`, the conversation shown,
   `pinned`, `last_active_at`), when it changes (at most every 3 s) and every 60 s meanwhile, so
   rakumux.com's Status, Folders and App pages list the account's sessions, show a session's
   conversation from the uploaded chats, and tell a machine that's away. Each session's 8 most
   recent places go too, as names only (`PlaceState`: a path in the session's folder, `.` for
   the folder itself, else its last component; branch, worktree, `edited`, `last_at`), and
   only once the cloud's answer said it takes them (`sessions-stored` `accepts: ["places"]`).
   A live session whose agent the feed takes sends its agent's latest step too (`output`: its
   `agent_output`, the line its row shows, cleaned and masked as chat text is, run into one
   line, at most 300 characters), only once the answer `accepts` `output`; as it changes the
   list, it goes with it, at most every 3 s, so rakumux.com shows what each agent is doing. A
   list that would pass the contract's 256 KiB goes without places and outputs. The list says
   `capabilities: ["reply_attachments", "new_sessions", "new_session_agents", "delete_sessions", "rename_sessions"]`
   (and `heartbeats` while the daemon runs them),
   and `resources` as below, and this Rakumux's version (`rakumux_version`).
   **Releases on rakumux.com** (`feed/updates.rs`; contract `contracts/feed/`, "Releases and
   updates"): each replies read may say the newest release (`release`), which every feed page
   gives TUIs (`FeedPage.release`), so they offer it within a feed read of its publication. **A
   machine updates only from itself** (`U`, automatic updates, the installer): the list never
   says `remote_update` (releases up to 0.1.62 did, and installed the release asked on rakumux.com or in
   the app) and the service never reads a replies read's `updates`, so whoever can write to
   rakumux.com can't have a machine install anything; one asked anyway is never answered and
   rakumux.com expires it. The `updates.json` an older release kept in `sensagent/status/` is
   left unread.
   **rtop on rakumux.com** (`feed/resources.rs`, `ResourceSync`; contract `contracts/feed/`,
   "Resources"): the list says `capabilities: ["resources"]` only while the daemon announces
   `resources` (read at each connect; an `unsupported` answer drops it too), so rakumux.com tells
   a machine whose daemon is too old from one still reading. While someone has rtop open on
   rakumux.com, a replies read answers `resources_wanted`; then (signed in, the feed on, the
   name confirmed) the service asks the daemon what everything uses (`resource_usage`) every 2 s
   on the replies worker and uploads each reading after the first (`POST /api/v1/feed/resources`),
   with rates from the last two: the machine's CPUs, CPU share, memory and network a second;
   Rakumux's own processes added up by role (`server`, `window`, `api`, `account_service`,
   `other`, from the clients' hello names) with how many; and each session the list has, by id,
   its processes added up and counted. Never a process name, command line, pid or path, never a
   private session or another machine's. It stops when an answer says `wanted: false`, when
   neither a read nor an answer asked for 30 s, or when the feed goes off, and keeps nothing
   but the last reading (dropped when it stops); a daemon without `resources` isn't asked again
   until it reconnects.
   **New sessions from rakumux.com** (`feed/new_sessions.rs`, `NewSessionSync`; contract
   `contracts/feed/`, "New sessions"): on rakumux.com the user can ask one of their machines
   for a new session in a folder its session list names, a login shell or one agent (any of the
   feed contract's agents; GitHub Copilot, Cursor, Pi, Grok, Kimi Code, Droid and Amp only of a
   machine whose list also says `new_session_agents`, and Antigravity CLI only of one that also
   says `new_session_agents.antigravity`, as this one's does). Because its list says
   `new_sessions`, the machine's replies read
   brings the requests pending for it (`new_sessions`, with every read until reported, so
   pokes and the replies read's pace serve them too), while the feed is on and once its name
   is confirmed. The service starts each through the daemon as the user (`session_create`):
   in the folder of the sessions it lists (live or exited, never a private one or another
   machine's) whose name (`folder_of`, the last path component) is the request's, the one of
   `folder_session` (a session rakumux.com listed there) when two folders share the name;
   never a path or a program from the cloud. The session is a login shell in that folder with
   a generated name, the daemon's environment and default size, and for an agent its own
   command (`claude`, `codex`, `opencode`, `copilot`, `cursor-agent` (never `agent`, which Grok
   installs too), `pi`, `grok`, `kimi`, `droid`, `amp`, `agy` for Antigravity CLI) typed in as a
   startup command, as
   `rakumux new --cmd` would, with the request's `args` after it when it has them (its list
   says `new_session_args`, so rakumux.com sends arguments to no machine that would drop them;
   1 to 32, each one visible line of at most 1024 characters and bytes, signed with the rest):
   each one word, bare when it's only `[A-Za-z0-9_@%+=:,./-]`, else in single quotes, a leading
   `~/` left outside them (`shell_word`), so the shell expands nothing else in it. The
   arguments rakumux.com suggests, and the options it checks them against (every one each
   agent's `--help` lists, `AgentCommand::accepts`), are the contract's `agent-commands.json`,
   generated from `integrations/commands.rs` (a session-core test fails when they differ;
   `RAKUMUX_UPDATE_CONTRACTS=1` rewrites it). It reports `created` with the session's id and name
   (`POST /api/v1/feed/new-sessions/status`), or `failed`: `folder_unknown` (no listed folder
   of that name, or several without `folder_session` saying which), `refused` (the daemon's
   error); `not_accepted` stays in the contract for older releases, which send it while their
   `sessions.remote_sessions` is off (now ignored and dropped from `config.json`). One at a time; each
   id is marked handled before the daemon is asked and kept with the reports not yet taken in
   `sensagent/status/new-sessions.json` (0600, two hours), so a request is started at most once
   whatever happens to the service (one it stopped starting before the daemon answered isn't
   reported; rakumux.com expires it after 10 minutes). The new session is followed at once
   (before its `created` event) and, on a Sprite, held up 20 s. A first prompt asked for with
   it never reaches the machine with the request: rakumux.com writes it to the new session as
   a session message once it's `created`, typed in like any.
   **Sessions deleted from rakumux.com** (`feed/session_deletions.rs`, `SessionDeletionSync`; contract
   `contracts/feed/`, "Deleting sessions"): because its list says `delete_sessions`, the machine's
   replies read brings the deletions asked of it (`session_deletions`, with every read until reported),
   while the feed is on and its name is confirmed. The service deletes each through the daemon as the
   user (`session_delete`, so into the session history), only a session it lists to rakumux.com (live or
   exited, never private or another machine's), and reports `deleted`, or `failed`: `not_listed`,
   `refused` (`POST /api/v1/feed/session-deletions/status`). One at a time; each id is marked handled
   before the daemon is asked and kept with the reports not yet taken in
   `sensagent/status/session-deletions.json` (0600, two hours), so a request is carried out at most once.
   **Sessions renamed from rakumux.com** (`feed/session_renames.rs`, `SessionRenameSync`; contract
   `contracts/feed/`, "Renaming sessions"): because its list says `rename_sessions`, the machine's
   replies read brings the renames asked of it (`session_renames`, with every read until reported),
   while the feed is on and its name is confirmed. The service renames each through the daemon as the
   user (`session_rename`, so `auto_named` goes and automatic titles leave the session alone, as after
   `r`), only a session it lists to rakumux.com (live or exited, never private or another machine's),
   and only to a name as the daemon takes it (one line, trimmed, at most 64 characters; a request with
   another is left out and expires), and reports `renamed`, or `failed`: `not_listed`, `name_taken`
   (the daemon's `invalid_argument`: another session of its folder has it), `refused`
   (`POST /api/v1/feed/session-renames/status`). Its next session list carries the new name. One at
   a time; each id is marked handled before the daemon is asked and kept with the reports not yet
   taken in `sensagent/status/session-renames.json` (0600, two hours), so a request is carried out at
   most once.
   **Heartbeats on rakumux.com** (`feed/heartbeats.rs`, `HeartbeatSync`; `feed/heartbeat_actions.rs`,
   `HeartbeatActionSync`; contract `contracts/feed/`, "Heartbeats"): while the daemon announces
   `heartbeats` the session list says `heartbeats`, and once its answer `accepts` `heartbeats` (with
   the feed on and the name confirmed) the service reads `heartbeat_list` every 5 s and uploads the
   whole list (`POST /api/v1/feed/heartbeats`, at most 50) when it changes and every 10 minutes:
   each heartbeat's folder name (never a path), agent, schedule, whether it's on or its agent is
   still setting it up (`awaiting_approval`), `by_agent` (a session made it), `updated_at`, next run, runs and last run, its command
   and task masked as chat text (the home directory as `~`); the session list marks each run
   (`heartbeat`) and, once the answer also `accepts` `run_sessions`, each session a run's session
   started (or one of that run's sessions did) with its run (`heartbeat_run`), so rakumux.com and
   the app list those under their run in Heartbeats, never in the session list. The replies read brings the actions asked of them on rakumux.com
   (`heartbeat_actions`), one at a time: only `pause` is carried out, signed by a paired device
   (`heartbeat_action`, below; else a signature refusal), as the user (`not_listed`,
   `incomplete` or `refused` when the daemon won't); `enable` and `run` fail `refused`, the daemon
   never asked, since whoever can write to rakumux.com could otherwise have a command run here:
   heartbeats are turned on and run only from this machine (the Heartbeats tab, `rakumux
   heartbeat`, its agents) (`POST /api/v1/feed/heartbeat-actions/status`). Each id is
   marked handled before the daemon is asked and kept with the reports not yet taken in
   `sensagent/status/heartbeat-actions.json` (0600, two hours), so an action is carried out at most
   once.
   **Signed commands** (`rakumux_sensagent::signing`, `feed/pairings.rs`; contract
   `contracts/feed/`, "Signed commands" and "Pairing"): what rakumux.com asks of this machine
   (replies, session messages, answers and picks, new sessions with their first prompt,
   deletions, renames, heartbeat pauses) is carried out only when a device paired with it signed it, so
   whoever can write to rakumux.com's database or call its API can't make it act. A device is a
   key in a browser (format `p256`: a non-extractable WebCrypto key the signer site's frame
   keeps for rakumux.com and signs with as the user sends, no prompt) or the phone app's (the
   same format, ECDSA P-256 over the command, signature in ASN.1 DER), or a browser's passkey
   for the signer site (`signing::SIGNER_ORIGIN`, `https://rakumux-sign.com`;
   `RAKUMUX_SIGNER_ORIGIN` for development: a WebAuthn assertion whose challenge is the command's
   SHA-256, user presence and verification set). A browser key signs whatever rakumux.com's own
   code hands its frame, so it doesn't stop someone who changes the code rakumux.com serves. Each command is its exact JSON bytes, `{v: 1, kind, machine (this machine's id), id
   (the request's), at, expires (at most an hour on), …}`; one guard on the owner thread
   (`signing::Guard`, shared by `ReplySync`, `NewSessionSync`, `SessionDeletionSync`,
   `SessionRenameSync` and `HeartbeatActionSync`) compares what it would act on with what was signed (a
   reply's text as it came, never as cleaned for typing; its files by name and SHA-256, checked
   as each is downloaded, `Fetched::Forged`), and refuses with `unsigned`, `unknown_device`,
   `bad_signature` or `expired`, each kind's failure. Every command needs a signature, a
   device paired or not (the session list says `signed_only`; until one is paired, nothing
   asked on rakumux.com is carried out), but for replies and session messages this machine's
   own TUI wrote (`ReplySync::written`, memory only). Pause is a `heartbeat_action` command
   (`heartbeat`, `action`). Releases up to 0.1.63 carried out unsigned commands while no device
   was paired, and Pause always. A new session's first prompt, which rakumux.com writes as a
   session message once the session is `created`, carries the new session's signature and goes
   only into the session started for that request, once (`Guard::first_prompt`). Devices are
   paired at this machine (`signing::pairing`, `PairingSync`): `rakumux devices pair`, `D` in the TUI or
   Settings → Paired devices shows a one-time code (`ABCD-EFGH-JKMN`, 60 bits, five minutes, one try), the
   signer site's link `/pair#CODE` and its QR code (the app scans it); the service opens the
   pairing at rakumux.com under the code's first group only (`POST /api/v1/feed/pairings`,
   another code when `pairing_taken`), reads replies every 2 s while it waits, checks the
   proposal's tag (HMAC-SHA256 keyed with the whole code over the pairing's id and the device),
   shows the device's name and fingerprint (6 bytes of its key's SHA-256, which the device shows
   too) and keeps it only on `y` (`sensagent/paired-devices.json`, 0600, at most 32), then
   reports (`POST /api/v1/feed/pairings/status`). The session list says `signed_commands` and `signed_only`, and to
   a cloud that `accepts` it this machine's id and its devices (key id, format, name; never a
   public key). `rakumux devices ls` and `rm` list and forget devices; with the last one forgotten,
   nothing asked on rakumux.com is carried out until another is paired. What became of each signed command, and of each one
   refused, is kept in `sensagent/signed-commands.log` (`signing::log`: JSON lines, 0600, 1 MiB
   and one older `.1`; when, kind, request id, the device's key id and name, the session; never
   a reply's text; once per request, though a reply is checked at every read), which `rakumux
   devices log [--json]` shows. A reply written in another machine's TUI isn't signed, so
   it's refused (`unsigned`).
   **Workspaces on rakumux.com** (`feed/session_moves.rs`, `SessionMoveSync`; `feed/sessions.rs`;
   contract `contracts/feed/`, "Workspaces"): while the daemon announces `workspaces` (read at each
   (re)subscribe) the session list says `workspaces`, and once its answer `accepts` `workspaces` it
   carries every workspace by name (`workspaces`, oldest first, empty ones too, at most 100) and
   each session's (`workspace`, absent for none). `workspace_list` is read at each (re)subscribe,
   every minute, after a move, and when a session's event names a workspace not read yet. The
   replies read brings the moves asked on rakumux.com or in the app (`session_moves`), one at a
   time, while the feed is on and the name is confirmed: each is carried out only when a paired
   device signed it (`move_session`: `session`, `workspace`, null for none), only for a session
   the list has, as the user: into the workspace of that name (exactly, else ignoring case, else a
   new one made here) or out of any, and reported `moved`, or `failed` (`not_listed`, `refused` or
   the signature's refusal; `POST /api/v1/feed/session-moves/status`). Each id is marked handled
   before the daemon is asked and kept with the reports not yet taken in
   `sensagent/status/session-moves.json` (0600, an hour). A workspace made on rakumux.com with no
   session in it stays the account's own; a machine is never asked to make an empty one.
   **Workspaces renamed and deleted from rakumux.com** (`feed/workspace_changes.rs`,
   `WorkspaceChangeSync`; contract `contracts/feed/`, "Workspaces"): while the daemon announces
   `workspaces` and `workspaces.rename` (read at each (re)subscribe), the session list says
   `workspaces.edit` too. The replies read brings the workspaces asked on rakumux.com or in the app
   to rename or delete (`workspace_changes`), one at a time, while the feed is on and the name is
   confirmed. Each is carried out only when a paired device signed it (`workspace_change`:
   `workspace`, `action`, `name`, null for a delete), as the user, on the workspace of that name
   (exactly, else ignoring case): a rename (`workspace_rename`) or a delete (`workspace_delete`:
   its sessions are then in none). It is reported `done`, or `failed` with `not_found`,
   `name_taken`, `refused` or the signature's refusal (`POST
   /api/v1/feed/workspace-changes/status`); the workspaces are read again at once, so the next
   session list carries it. Each id is marked handled before the daemon is asked and kept with the
   reports not yet taken in `sensagent/status/workspace-changes.json` (0600, an hour).
   **Logs for the owner's viewer** (`feed/logs.rs`, `LogSync`; contract `contracts/feed/`, "Logs"):
   while `GET /api/v1/features` says `logs: {level}` (rakumux.com decides per account, owners only
   unless the deployment says otherwise) and this machine's name is confirmed, the service follows
   the home's `logs/` files (`ptyd.log`, `api.log`, `status-service.log`, `tui.log`, `mcp.log`; never
   `tui-input.log`), masks each line at or above that level (`chat_text`, the home directory as `~`,
   at most 2048 characters) and uploads batches of up to 100 (`POST /api/v1/feed/logs`), scanning
   every 15 s; the same line again within a minute is dropped. The daemon, API, TUI and MCP server
   only write their files and never talk to rakumux.com. Where each file is read up to is kept in
   `sensagent/status/logs.json` (0600); a file it has no record of is followed from its end, so
   nothing from before it was asked goes up. `session_core::logfile` writes `tui.log` (panics, the
   daemon connection lost) and `mcp.log` (the server failing).
   **Enrolled machines** (`rakumux_sensagent::enrolment`, contract `contracts/feed/`, "Enrolled
   machines"): a machine with no sign-in of its own (your Sprite) gets one from a signed-in
   machine of the account: `OwnerRequest::MachineEnrol {machine_id, name, wake_url}` →
   `POST /api/v1/machines/credentials` with its Clerk token gives the machine's secret (`rkm_…`,
   once; rakumux.com keeps its hash, one per machine, enrolling again revokes the earlier one),
   answered as the contents of its credential file; `MachineRevoke` → `DELETE`. A home with
   `sensagent/machine-credential.json` (0600, a file of this user) is that machine: its service
   never signs in with Clerk but trades the secret (`POST /api/v1/machines/token`) for
   rakumux.com's access tokens (`rkma.v1.…`, 15 minutes), kept and renewed as a Clerk sign-in's
   are (`TokenProvider`; at the start, else again from 10 s doubling to 10 minutes while
   rakumux.com can't be reached, never once the secret was refused: connect it again), and
   reads no feed back (no TUI runs there). Those tokens reach what a machine does (its uploads,
   rtop's readings among them, its own replies, the features read, AI titles) and nothing else;
   the feed masks both kinds.

11. **Other machines and Sprites** (`ptyd/src/machines/`, `tui/src/sprites.rs`): the daemon
   reaches other machines running Rakumux (`machine_add {name, url, token}`, `machine_list`,
   `machine_remove`; capability `machines`) through their `rakumux-api` `/v1/daemon`, a
   WebSocket (`machines/pipe.rs`: rustls, tungstenite). A machine's sessions exist there only:
   this daemon keeps a pointer to each (its id, machine and the local folder it's listed under)
   and its last view in `machines.json` (0600, with the machines' tokens), lists them to user
   callers with `SessionView::machine` set and `scope` the local folder, forwards requests
   naming them, relays attaches, and merges the machine's events into user subscriptions
   (session callers never see them; the account service treats them as private). A connection
   opens when something needs the machine and closes a minute after its last use unless one of
   its agents works or someone is attached, so a machine that pauses when idle can. What a
   machine sends is taken as data: only sessions of its own are kept (never one with the id of
   a session here or another machine's, nor one it lists from machines of its own), at most 500,
   each view at most 256 KiB as JSON, with control characters removed from its text; a request
   gets 30 s to be answered (a wait its own timeout and 10 s, on a connection of its own), and a
   connection silent for 90 s is closed. A connection from another machine (hello client
   `machine`, which `/v1/daemon` gives) reaches this machine's own sessions only: no other
   machines' sessions, events or `machine_*` requests, so machines that added each other (or a
   machine added to itself) don't loop.
   `CreateSession::machine` creates there, in `<its home>/<local folder name>` once that's
   there (a checkout, or any folder when there's nothing to clone), else in its home itself,
   nothing made, with the machine's own environment and the `prefill` (the clone, typed,
   never run). **Your Sprite**: `rakumux sprite
   connect` (or the TUI's `☁ Sprite` toggle on `+ New session`, `N`, per folder:
   `sessions.sprite_folders`) sets up a Fly.io Sprite with the user's own Sprites token
   (`SPRITES_TOKEN`, `~/.rakumux/sprites.json` (0600), or the `sprite` CLI's: macOS's
   keychain, read with `/usr/bin/security` as the CLI writes it, else its keyring files; it
   never leaves this computer): created when missing (`my-sprite`), Rakumux installed with `install.sh`
   (a development build then uploads its own `rakumux-ptyd` and `rakumux-api` and restarts the
   daemon in place), `rakumux-ptyd serve` and `rakumux-api` as Sprite services behind its public
   URL on port 8080, a remote token of its own in its `remote.json`, then `machine_add`. Signed
   in, it then enrols the Sprite for the feed (component 10): it writes the credential and `machine.json` (the daemon's machine id for it,
   and its name) into the Sprite's `~/.rakumux/sensagent` (0700) and runs `rakumux
   status-service` as the Sprite service `rakumux-status`, so the Sprite's agents' replies reach
   the feed and yours reach them, laptop open or not; `rakumux sprite disconnect` revokes it.
   When it's set up, the dialog shows what's there (`SpriteState::Ready`: Rakumux, the feed,
   which of claude, codex and gh it has) and what's left in a folder's first session; Enter
   opens it. That session starts in the Sprite's home with `sprites::clone_command` typed: for
   a GitHub `origin` `gh auth status … || gh auth login && gh repo clone owner/repo ~/<name>`
   (a new Sprite has no SSH key), else `git clone <origin> ~/<name>`, then `&& cd ~/<name>`
   (`rakumux new --sprite` types it too). A folder with `.env` files (`.env`, `.env.*`, up to
   4 folders down, never in hidden ones, `node_modules`, `target` or a checkout of its own)
   is asked about once (`SpriteState::Env`, `sessions.sprite_env_copy`); copied, they go to
   the Sprite as one archive (`~/.rakumux/env/<name>.tar`, 0600, through the Sprites API)
   before each of its sessions there, and the clone's command unpacks it into the clone
   (`tar --skip-old-files`: never over a file the clone has).
   rakumux.com wakes a paused Sprite at its URL when a reply is written to it; a request runs a
   paused Sprite only while it lasts, so the account service, finding its tick late (paused or
   asleep), holds the Sprite up 20 s with a Fly task of its own (`refresh/awake.rs`,
   `rakumux-replies`), again after each reply it types in, reads its replies at once and
   reconnects to be poked. Inside a Sprite (`/.sprite/api.sock`, `session_core::sprite`) the
   daemon holds a Fly task (`control/keep_awake.rs`) while an agent works and wrote output in
   the last 10 minutes, and a minute after (its last reply leaves), since a Sprite pauses soon
   after its last connection closes and freezes what runs.

## File structure

Agent-specific hooks, detection profiles, resume code, question dialogs' drivers and prompt
readers (`choices.rs`)
(`questions.rs`), command lines (`command.rs`), the OpenCode, Kimi Code and Amp plugins and the Pi extension (each with its
installer) live under
`integrations/{open-code,claude-code,codex,pi,copilot,cursor-agent,grok,kimi,droid,amp,antigravity}/`. Shared engines live in `integrations/`.
See [integration boundaries and protocol](integrations/README.md). New integrations go there,
not in UI handlers, API/MCP transport or control policy. Optional version-1 `Report.activity`
is self-only (`session.activity` capability). The daemon validates, timestamps and expires
activity, and drops a busy hook state that the agent's own screen has shown idle since the
last hook (a turn that ended without one). An update from a subagent's own conversation
(one the activity already counted: Droid's and Grok's subagents hook under their own ids) is
that subagent's heartbeat, never the parent's phase, conversation or working directory. The
TUI animates busy markers locally without network calls.

```
rakumux.sh                 # launcher (entry point)
build.sh                     # local build
release-scripts/             # every release script; release.sh is the entry point: GitHub release,
                             # then npm (--targets selects platforms); see install/AGENTS.md
api/                         # rakumux-api (external HTTP API), see api/README.md
  openapi.yaml               # the API contract (OpenAPI 3.1)
  src/                       # main, server, instance (flock), discovery (api.json), remote
                             # (remote.json, Tailscale addresses), routes, guard (Host/Origin/
                             # bearer, identity, remote rules), query, sessions, streams (WebSocket
                             # attach and events), folders, workspaces, daemon (clients per
                             # identity), dto, error, detach, probe, log, time
  tests/                     # api_e2e (real binary + real daemon, remote listener on loopback,
                             # WebSocket clients), openapi_sync
mcp/                         # rakumux-mcp (MCP server for agents), see mcp/README.md
  src/                       # main, server (rmcp adapter), tools, client (API, discovery, identity),
                             # launch (rakumux-api --detach), render, untrusted, instructions
  tests/                     # mcp_stdio (stub API), full_stack (mcp → api → ptyd)
shell/                       # launcher, build and hook scripts (see shell/AGENTS.md)
install/                     # npm, Homebrew, release notes and keys (see install/AGENTS.md)
landing/                     # marketing site: standalone Next.js static export for Vercel (landing/README.md)
auth/AGENTS.md               # deferred auth design notes
tests/                       # manual test instructions and remaining shell tests
tui/
  Cargo.toml                 # workspace: ".", crates/vt, crates/session-core, crates/ptyd, ../api, ../mcp
  crates/
    session-core/src/
      lib.rs                 # PROTOCOL_VERSION, env variable names
      model.rs               # ScopeRoot, SessionView, SessionStatus, Lifecycle, Creator, AgentInfo,
                             # Reported, LaunchSpec, ResumeSpec, TerminalView
      ids.rs                 # SessionId (ULID), PaneId (standalone terminal), TerminalId, Token
      api.rs                 # Hello/Auth, Request, Response, errors, stream commands/events, events
      frame.rs               # [u32 len][u8 kind][payload] codec
      paths.rs               # Layout (~/.rakumux, run dir, socket), Registration, find_ptyd_binary
      commands.rs            # agents' command lines for heartbeats (mounted from integrations/)
      remote.rs              # RemoteConfig (remote.json), pairing token, is_tailscale (the ranges)
      sprite.rs              # the Fly Sprite this runs on: tasks that hold it running
      tailscale.rs           # this machine's Tailscale addresses (ranges + Tailscale's interface, or
                             # `tailscale status`), MagicDNS name
      client.rs              # SessionApi trait, Client, AttachStream, EventStream
    vt/src/
      lib.rs                 # Emulator (passive / responding), query responder, Modes, Event
      program_status.rs      # OSC 7501 (Program Status Protocol) reports: ProgramStatus
      input.rs               # encode_key, encode_paste, encode_mouse
    vt/examples/             # spike.rs (fidelity), throughput.rs
    ptyd/src/
      main.rs, server.rs     # `rakumux-ptyd serve | --version`; accept loop, hello, dispatch, streams
      registration.rs        # single-instance claim, socket, service.json
      control_api.rs         # Control trait (server ↔ control)
      control/               # ControlService: registry, scope, identity, permissions, waits, audit,
                             # replies (reply capture's memory-only ring), places (where sessions
                             # worked), program_status (a program's OSC 7501 records), schedule
                             # (heartbeats' due times, local time), service/heartbeats (heartbeat
                             # requests, the scheduler, runs, a new session's first input)
      host.rs                # TerminalHost trait (control ↔ terminals), SpawnSpec, HostEvent
      terminal/              # Host: PTY actors, emulators, replay ring, attach fan-out, adopt/handoff
      handoff.rs             # restart in place: HandoffState across exec, target check
                             # detection/resume modules are mounted from integrations/
      persist.rs             # ScrollbackStore: sessions/<id>/{scrollback.ansi, meta.json}
      procinfo/              # foreground process (name, command line, the file it runs: `exe`), cwd,
                             # RSS (Linux /proc, macOS libproc); the process table, the machine's
                             # counters, TCP traffic per socket (tcp.rs, Linux)
      resources.rs           # resource_usage: the daemon's, clients' and sessions' processes
      log.rs                 # ~/.rakumux/logs/ptyd.log
  src/
    main.rs                  # cli::dispatch, else the TUI event loop
    cli/                     # new, ls, attach, rename, kill, rm, daemon, remote, account, session (JSON)
    account.rs               # the account service's clients: AccountAccess (the TUI's port), LocalAccount
                             # (starts `rakumux status-service`), `status-service` itself
    remote_access.rs         # phone access: remote.json on/off/rotate, (re)starting rakumux-api, pairing
                             # (URLs, token, rakumux://connect link), autostart; PhoneAccess (the TUI's port)
    qr.rs                    # QR codes drawn with ▀ (pairing: `rakumux remote pair`, the pairing dialog)
    app.rs, app/             # TUI state, folders and the folder filter, handlers, session pipelines, config
                             # (see tui/src/app/AGENTS.md)
    ui.rs, components/       # rendering: session list, detail, Folders modal, dialogs, footer (session,
                             # messages, workspace), welcome tour, phone access (offer, pairing dialog with QR code),
                             # scrollbar (Help, a heartbeat's prompt)
    terminal_view/           # live terminal pane widget, key/mouse/paste encoding
    layout/                  # Master detail / Tabs geometry, tab bar, session cycling
    help/                    # Settings modal (General, Keys: actions table) and Help modal (docs, license)
    naming/                  # AI session naming (Anthropic / OpenAI over HTTPS), not while AI titles are on
    auth/                    # Clerk auth, deferred (feature flag off)
    clipboard.rs             # OSC 52 to the terminal this window runs in (Mux: in tmux also wrapped in
                             # its passthrough, in GNU screen in DCS pieces; TMUX / STY of the TUI)
    escape_time.rs           # keys whose escape sequence arrives in pieces (phones over SSH): a lone
                             # Esc waits for the rest of an arrow, Home/End, PgUp/PgDn, F1-F4 or a focus
                             # report: 25 ms on a local terminal and a desktop's over SSH (a key is one
                             # write); a phone over SSH (SSH_CONNECTION, SSH_CLIENT or SSH_TTY, and under
                             # layout::PHONE_BELOW columns) 300 ms in session mode and dialogs, 800 ms in
                             # Rakumux mode (the list and the feed)
    printable.rs             # text from elsewhere (paths, git names, reports, messages) as a
                             # terminal shows it: control characters as `?`; every TUI frame
                             # (`ui::draw`) and each value the CLI prints as text (not `--json`)
    updater.rs, version.rs, theme.rs, icons.rs (plain / emoji / Nerd Font marks)
  tests/heartbeat_tui.rs     # the left column, Heartbeats and Help's search in the real TUI, in a
                             # session of another daemon
  tests/heartbeat_sessions.rs # a heartbeat run's sessions through the real CLI and daemon: left
                             # out of `ls`, under the run in `heartbeat runs`, kept across
                             # restarts, into the history with their run, linked worktrees
  tests/mid_turn_replies.rs  # replies typed into Claude Code at work, end to end: real daemon and
                             # account service, a local rakumux.com (mid_turn/fake_cloud.rs, HTTPS
                             # through RAKUMUX_CLOUD_CA), a stand-in Claude Code (mid_turn/claude.sh);
                             # Linux, in `cargo test --workspace` (~30 s)
  tests/run_sessions_feed.rs # a run and the session it started in the feed's session list (`heartbeat`,
                             # `heartbeat_run` once accepted): real daemon and account service, the
                             # same local rakumux.com; Linux
```

## Session model

`session_core::model::SessionView` is what every client sees: `id` (ULID, opaque), `name` (unique
within the scope), `scope`, `is_self`, `cwd`, `status`, `exit_code`, `lifecycle`, `agent`,
`reported`, `created_by`, `parent_id`, `depth`, `children`, `launch`, `resume`, `created_at`,
`last_active_at` (when it was last used: created, revived by the user, gone into with
`session_touch`; the daemon's own revive after a crash isn't a use), `last_message_at` (when its
agent conversation last had a prompt or an agent message, by the conversation's own clock: the
newest the daemon's follower of `agent_output` saw, kept after the agent exits and in the
registry; the session row's age shows it, else `last_active_at`), `pinned`, `git` (`GitInfo {repo_root, branch, detached_at, worktree, repo}` of
the current cwd; `repo`: the `origin` remote URL's last path component without `.git`, from the
common git dir's `config`, else the main working tree's folder name (a bare repository's own,
`x.git` → `x`); a submodule names itself), `agent_output` (a live Claude Code, Codex, OpenCode, Pi, GitHub Copilot, Cursor, Grok Build, Kimi Code, Droid, Amp or Antigravity CLI session's latest reasoning,
tool call or reply as one line, from its conversation log or database, Amp's from the copy of its
thread its Rakumux plugin keeps: `integrations/output.rs`),
`user_prompt` (what the user last typed to that agent, read the same way), `agent_turn` (`{id,
messages, conversation_id?}`: that agent's current turn, the user's last prompt and every message
since, whose content `session_turn` returns; the conversation tells chats apart for their one
automatic AI title), `places` (below), `heartbeat` (`{heartbeat, run}`: the heartbeat this
session is a run of, below), `heartbeat_run` (`{heartbeat, run, session}`: the run this session
belongs to, its session having started it or one of the sessions it started; below), `workspace` (the workspace it's in, none without; below), and `terminal` (pid, foreground process, title, size,
`controlled`, `alternate_screen`, and `choice`: the prompt with numbered options its agent shows,
capability `session.choose`) while live. Folders are `ProjectView {path, name, sessions, live,
last_active_at, added_at, git}` on the wire.

- **Places** (capability `session.places`; `integrations/places.rs`, `control/places.rs`):
  where the session has changed files, most recent first, at most 32: `SessionPlace {path, git?,
  last_at, edited}`. A place is a git working tree, a repository's main checkout or a linked
  worktree (`path` = its `repo_root`, `git` its branch, or a detached HEAD's commit, linked
  worktree and repository name when last worked in; one kept before names gets it when touched), where its agent changed files (`edited`, always true): written
  or edited with its file tools (Claude Code's `Write`, `Edit`, `MultiEdit`, `NotebookEdit`;
  OpenCode's `write`, `edit`, `multiedit`; Pi's `write`, `edit`, from a codemode script too;
  what GitHub Copilot's file tools wrote, its `fileEdits`; Cursor's `Write`, `StrReplace`,
  `Delete`, `EditNotebook`; Grok Build's finished edits' diffs; Kimi Code's `Write`, `Edit` and
  the files it tracks before changing them, its subagents' too; Droid's `Create`, `Edit`,
  `MultiEdit`; Amp's `edit_file`, `create_file`, or any call Amp itself says changed files, its
  `sed -i` too; Antigravity CLI's `write_file`, `edit_file`) or patched (`apply_patch` however Codex or Amp calls it, OpenCode's `patch`,
  Droid's `ApplyPatch`). Working trees it only worked in (started in, `cd`'d into, searched, read
  from) are kept in memory and the registry, never listed, so one becomes a place, at its latest
  touch's time, once files there change: a session started in a main checkout that made a
  worktree and changed files only there lists that worktree alone. A known limit: other shell
  commands' writes (`sed -i`, a redirect, a script) aren't seen. A directory outside any
  repository is never a place, and those an earlier daemon kept are dropped as the registry is
  read (and from it at the session's next save). The daemon reads them from its agent's
  conversation, from its start (512 KiB a second) and then as it grows: Claude Code's entries'
  `cwd` and its tools' file paths, search roots, `EnterWorktree` and Bash `cd`/`git -C`; Codex's
  turns' `cwd`, shell calls' `workdir` and commands, and `apply_patch`'s files; OpenCode's tools'
  paths and commands; Pi's conversation's `cwd`, its tools' paths and `bash` commands, and the
  calls its codemode scripts made (`nestedCalls`); GitHub Copilot's directory as it starts,
  resumes and `/cd`s, its tools' paths and shell commands, and its `fileEdits`; Cursor's tools'
  paths and Shell calls' `working_directory` and commands (relative to its workspace, its
  transcript having no directory of its own); Grok Build's reads, searches, shell calls'
  `current_dir` and commands, and finished edits, its finished subagents' own logs included;
  Kimi Code's tools' resolved paths and Bash working directories and commands; Droid's session
  summary's `cwd` and `lastCwd`, and its tools' file paths, search roots, patches and `Execute`
  commands (a Task subagent's calls, in a session file of its own, aren't read); Amp's
  workspace, tools' paths and commands (`Bash`'s `cwd`), from its plugin's thread copy;
  Antigravity CLI's tools' paths, a workflow's `Cwd` and `run_command` commands. Its agent's working-directory reports and its terminal's directories count
  as worked in. Times are the conversation's own, so reading it again changes nothing, and a
  working tree's moves on a minute at a time; each session keeps 32 of each kind (changed, only
  worked in). Working trees in the agents' own data directories
  (`~/.claude`, `~/.codex`, `~/.copilot`, OpenCode's, `~/.cursor`, `~/.grok` and `~/.factory`
  but their worktrees, `~/.kimi-code`, `~/.amp` and Amp's cache and config, Claude Code's
  `/tmp/claude-<uid>`, Pi's `~/.pi/agent`, `~/.gemini/antigravity-cli`) and
  in `/proc`, `/sys`, `/dev` are never places. Kept in the registry, so ended sessions keep
  theirs; only paths are read. A working tree gone from disk (a worktree removed once its
  branch was merged, a checkout deleted) is forgotten, every session's, ended ones too: the
  daemon looks for each about once a minute and as it starts (`ControlService::sweep_places`). They stay on this machine (not in `rakumux-api`), except their
  names in the feed's session list (below).
- **Status**: `live` (terminal running), `exited` (process ended; final screen kept; Enter
  restarts), `dead` (record without terminal, e.g. after a reboot or daemon restart; saved
  scrollback shown; Enter revives). A session whose program the user ends from inside it in
  the TUI (`exit`, Ctrl-D, quitting the agent, while that window controls it in session mode) is
  deleted by that TUI right away (into the session history); one that ends in the background
  stays `exited`.
- **Lifecycle**: what the program (usually an agent) is doing: `working`, `blocked` (needs the user),
  `done` (finished a turn, not yet looked at), `idle`, `unknown`, `none` (no agent). Detected by the
  daemon from the screen and foreground process; agents can add a self-report. Hook activity wins
  over the screen, except an approval prompt on screen for an agent whose hooks report none
  (Cursor: its profile's `approvals_on_screen`). It goes stale after 2 minutes without a hook (10
  while subagents work), except a question or a prompt for permission (`NeedsInput`) in the
  conversation the daemon follows for that agent: a dialog waits silently and the screen check
  can misread it, so it lasts until a newer hook, the agent leaving, or that conversation moving
  on after it (`Follower::moved_at`, by the log's own clock: a prompt, an agent message or what
  the user's side adds, as Claude Code's tool result on an answer and the refused result and the
  interruption on an Esc, a prompt for permission refused; never its bookkeeping), fresh or not
  (no hook says it was answered); its log is read
  meanwhile though the screen is quiet, as any agent's is while it's `blocked`. Without a followed conversation it goes stale at 2
  minutes. Without hook activity, what an agent's program
  says through OSC 7501, the Program Status Protocol (Pi, Kimi Code: `idle`, `working`, `blocked`,
  `done`, `error`, `clear`, and child records counted as subagents), wins over the screen; the
  daemon's terminal answers the protocol's query, so they report.
- **Revive** starts a new terminal for a dead or exited session (same id, cwd and launch spec) and
  types its resume command (startup commands, a known agent's resume form, or one the agent
  reported). The daemon revives the sessions that were running by itself when it starts after an
  unplanned end (see "Recovery").
- **Session history** (capability `session.history`; `control/history.rs`): deleting a session
  (`session_delete`, from any client; the TUI's delete when its program ends from inside too)
  ends its program (its screen saved first) and moves its record to the registry's
  `deleted_sessions`, with what its view showed (agent, git context) and when; its saved output,
  command history, places and last message stay. A deleted session is in no list, subscription,
  folder count or `running.json`, is never revived by recovery and holds no name; `removed` is
  published as before. `session_restore` brings it back dead in its folder (renamed ` 2`, ` 3`, …
  when its name is taken; its parent link dropped when that session is gone) and publishes
  `created`; reviving it runs its resume command. Sessions deleted more than 90 days ago
  (`HISTORY_RETENTION_DAYS`) are purged with their files at daemon start and about daily. Machine
  sessions' history is their own machine's.

### Recovery

What survives what (`ptyd/src/handoff.rs` and `integrations/recovery.rs`):

| Event | Running programs | How sessions come back |
|---|---|---|
| Restart in place (`rakumux daemon restart`, `rakumux --new-server`, the TUI's restart offer, SIGUSR2) | keep running (same pids) | nothing to do: the new image adopts the PTYs, screens, history, tokens and bindings, and reads each session's screen and agent conversation at its first tick, a quiet one too; clients reconnect, a TUI in session mode goes back in |
| Crash, `kill -9`, reboot, SIGTERM | end | the next daemon start revives every session listed in `~/.rakumux/running.json`, with its resume command (not a use: `last_active_at` stays) |
| `rakumux daemon stop` (`daemon_shutdown`) | end | not revived (the user ended them); Enter revives one |

The resume command (`SessionView.resume`, `ResumeSpec`) is kept current while a session runs: every
few seconds, or when the foreground process changes, the control layer asks `resume::plan` about the
PTY's foreground process. A known agent gives `KnownAgent` (run on revive): Claude Code
(`~/.claude/sessions/<pid>.json` → `claude <flags> --resume <id>`), Codex (the rollout file the
process has open, else the newest `cli` thread of the folder in `~/.codex/state_<n>.sqlite` →
`codex resume <flags> <id>`) and OpenCode (the conversation its plugin bound, else the newest
top-level session of the folder in `opencode.db` → `opencode <flags> -s <id>`, or `opencode2 …`
when V2 was started under that name), GitHub Copilot (the session its process log last put in
the foreground, `~/.copilot/logs/process-<ms>-<pid>.log`, else the one it holds open, its hooks'
or its `--resume` → `copilot <flags> --resume=<id>`), Cursor (the chat whose `store.db` the
process has open under `~/.cursor/chats/`, else the one its hooks report, else the folder's
newest → `cursor-agent <flags> --resume <id>`, never `agent`; its commands that aren't a chat,
such as `agent login`, are typed back, not run), Grok Build (of the sessions
`~/.grok/active_sessions.json` lists for the process, the one its hooks named, else the one
written last → `grok <flags> --resume <id>`, also when started as `agent`), Droid (the
conversation its hooks report, else the newest top-level session file of the folder in
`~/.factory/sessions` → `droid <flags> --resume <id>`; `droid exec`, `droid mcp` and its other
commands are typed, never run) and Amp (the thread its plugin bound, else the one the process
continued, else Amp's last for the folder → `amp threads continue <id | --last> <flags>`;
`amp --no-tui`, a runner, is a command) and Antigravity CLI (the conversation the process holds
its presence lock on, `~/.gemini/antigravity-cli/presence/<id>.lock`, else its hooks', else the
folder's last in `cache/last_conversations.json` → `agy <flags> --conversation <id>`; its
subcommands and `-p` runs are typed, never run); each keeps the
flags that shape an interactive session (permissions, model, …). Pi (the conversation its
extension bound, else the folder's newest file under `~/.pi/agent/sessions/` → `pi --session
<file>`) hides its arguments, so only what its conversation keeps (model, thinking level) comes
back; Kimi Code (the conversation its plugin's hooks named, else the one the process holds a
lock on during a turn, else the folder's newest under `~/.kimi-code/sessions` → `kimi -r <id>`)
wipes its, and the conversation keeps its mode and model. Any other program gives
`LastCommand`: its command line is typed at the prompt on revive but not run. A shell back at its
prompt for 15 s clears it. An agent's own report (`ReportedByAgent`) wins while an agent runs.
Startup commands always run on revive.

## Protocol (v1)

Defined in `session-core/src/{api.rs, frame.rs}`.

- Unix socket `/tmp/rakumux-<uid>/ptyd-<hash>.sock`; peers with another UID are rejected.
- Frames: `[u32 BE length][u8 kind][payload]`, max 8 MiB. Kind 0 = JSON control message; kind 1 =
  raw terminal bytes (output frames start with a `u64` offset).
- First message `hello { protocol, client, version, auth }` with `auth` = user token (from
  `service.json`), session id + token (from the session's environment), or `delegated` (user token +
  agent kind + conversation id: acts as the running session that bound that conversation; capability
  `auth.delegated`). Then strictly alternating request/response, or a stream after `attach` /
  `subscribe`.
- Requests (`op`): `ping`, `session_list`, `session_get`, `session_create`, `session_rename`,
  `session_kill`, `session_delete`, `session_history`, `session_restore`, `session_revive`,
  `session_report`, `session_read`, `session_wait`, `session_send`, `session_submit`,
  `session_answer`, `session_touch`, `session_pin`, `session_bind`, `project_list`,
  `project_add`, `project_remove`, `attach`, `subscribe`, `daemon_status`, `daemon_shutdown`,
  `daemon_restart` (user only, capability `daemon.restart`: `{binary?}`; the daemon checks that
  `binary handoff-versions` reads its state, answers `ok`, closes every connection and execs
  it). `session_list` and `subscribe` take `scope` and/or `scopes`
  (user callers get the union), or `all` (user callers: every scope, including ones that get
  their first session after a `subscribe`; `scope`/`scopes` are then ignored). Capabilities
  `projects`, `session.pin`, `session.git`, `auth.delegated`, `sessions.all` and `daemon.restart`
  advertise the additions. `session_turn {id}` (user only, capability `session.turn`) returns a
  live agent's current turn: `TurnContent {id, prompt?, messages, total}`, the newest 100
  messages, each one line of at most 600 characters, for AI titles. A follower that starts on a
  log longer than its 256 KiB tail (a new agent process, a restart in place, another
  conversation) reads the tail's turn from its prompt when that's within 8 MiB before it. `session_submit {id, text,
  quiet_ms?, expect_foreground?, refuse_if_blocked?}` (paste, then Enter in a write of its own 500 ms later, nothing
  written between them: Claude Code drops an Enter that comes with a paste ending in `.png`/`.jpg`/`.gif`/
  `.webp` while it checks for an image, leaving the text unsent): with `quiet_ms` (capability
  `session.submit.quiet`) it's refused with `session_in_use`, unaudited, while the session's
  controller typed within that time; with `expect_foreground` (a process name, capability
  `session.submit.expect`) it's refused with `foreground_changed`, unaudited, unless that
  program is in the foreground as the daemon reads it again then; a daemon without them submits
  anyway. With `expect_foreground` the Enter is never written once another process group took
  the foreground after the text (`pty_io::write_inputs`): text meant for an agent that just
  exited stays unrun at its shell's prompt (without it, the text is type-ahead, as typing is).
  With `refuse_if_blocked` (capability `session.submit.blocked`) it's refused with
  `session_blocked`, unaudited, while the session's agent asks something (lifecycle `blocked`:
  a permission prompt, a question or a menu, which would take the text as its answer) as the
  daemon has it or as detection (`detect::detect`) reads its screen and foreground process then,
  and the same while detection reads `unknown` for an agent whose profile knows its prompt and
  doesn't take a screen without markers for idle (`detect::knows_its_prompt`: Claude Code, Codex,
  OpenCode, Pi, GitHub Copilot, Grok Build, Kimi Code, Aider, Antigravity CLI): it's starting, though its hooks
  may say idle, and would lose the Enter, or shows a screen of its own;
  and its Enter is written only if detection, run again on the terminal's writer thread when the
  Enter is due (`host::EnterCheck`, asked without any lock), still sees no such prompt, so one
  that opened during the pause never takes the Enter as its answer (the text stays unsent in the
  input box). A daemon without it submits anyway. Each such submit that goes in writes one line
  to `ptyd.log`: the lifecycle the daemon had, its hook activity and age, what detection read
  then and of which agent, the foreground process and the terminal size, never the text; an
  Enter held back writes another.
  The daemon asks the terminal without its state lock.
- `session_choose {id, key, option, quiet_ms?}` (user only, capability `session.choose`;
  `integrations/choices.rs`, `integrations/claude-code/choices.rs`): picks option `option` of the
  prompt with numbered options the session's agent shows, as the daemon reads it off the screen
  at each output while detection reads the agent asking (`TerminalView::choice`: `ChoicePrompt
  {key, title?, detail?, question, options: [{number, label}]}`; Claude Code's prompts for
  permission and its plan to approve, whose option that opens a field to type in isn't listed;
  `key` an FNV-1a hash of what it shows, so another command or question has another). Only while
  the screen shows the prompt `key` names offering that option and the agent asks something
  (else `question_gone` / `invalid_argument`, nothing typed) and nobody typed there within
  `quiet_ms` (`session_in_use`): the option's number, one key, and `ok` once the prompt left the
  screen (3 s at most, else `not_taken`). Audited and logged with the option's number.
- `session_answer {id, call_id, answers: [{question, choices?, text?}], quiet_ms?}` (user only,
  capability `session.answer`; `control/answers.rs`, `integrations/questions.rs`): answers the
  question the session's agent asks in a dialog of its own, never a prompt for permission (those are `session_choose`'s). Claude
  Code's `AskUserQuestion` (`integrations/claude-code/questions.rs`), and, each with a capability
  of its own (`session.answer.copilot`, `.droid`, `.opencode`, `.grok`, `.kimi`, `.antigravity`), GitHub
  Copilot's `ask_user` (a form; `integrations/copilot/questions.rs`), Droid's `AskUser` (a
  questionnaire; `integrations/droid/questions.rs`), OpenCode's `question` (1.x and 2, read from
  its database), Grok Build's `ask_user_question`, Kimi Code's `AskUserQuestion` and Antigravity
  CLI's `ask_question` (`session.answer.antigravity`), whose dialogs
  pick an option by its number (`integrations/numbered.rs`, a reader of each one's screen in its
  folder); other agents get `unsupported`. The daemon follows the
  conversation's questions as it reads the log (`agent_output::questions::Asked`: the newest
  question call of the main conversation without a result, and the question calls whose results
  it read lately), and before any key checks: that `call_id` is that open question (else
  `question_gone`), that `answers` fit its questions in order, by their text, with options they
  offer, one for a question that takes one (else `invalid_argument`; a call whose questions the
  driver can't answer has none), that its screen shows that question's dialog (its text and its
  options in order, where the agent draws them; Claude Code's, taller than the terminal, by what's
  left of its text and its options, and only when just one of the questions fits that) and that the agent asks something (lifecycle
  `blocked`, or detection reading its screen so: else `question_gone`), and that nobody typed
  there within `quiet_ms` (else `session_in_use`). It then works the dialog a step at a time
  (`host::TerminalHost::send_keys_when_quiet`, one key or the text per write), each planned from
  the screen just read (with its styles, `TextFormat::Ansi`, for Droid, whose cursor is only
  bold: `Dialog::styled`) and counted as taken once the dialog moved on and stayed so for 150 ms
  (3 s at most). Claude Code: `up`/`down` to the row, `enter` for one choice, `space` for each box
  of a question that takes several, the free answer typed on its row, `Next`/`Submit` and
  `enter`, the review page's answers checked against the answers given, then `enter` on `Submit
  answers`. Copilot: a page per field in the dialog's order (the log's, by field name, may
  differ), `up`/`down` and `enter` for a choice (yes or no too), `space` for each box of several,
  the free answer typed with the cursor on `Other` (in the box drawn under the dialog), a text
  field typed, `enter` on each page and the last one's giving the answers; a form with a text
  field shown filled in already (a `default`) isn't answered. Droid: an option's number picks it
  (or, for a `(multi)` question, ticks it), `down` to the free answer's row to type it, and to
  `Submit`/`Next`; the last question's answer gives them all. OpenCode, Grok Build, Kimi Code: an
  option's digit (picks it and moves on, or ticks its box), the free answer's key (Grok's `z`,
  else the number after the options), its text and `enter`, `tab` (Grok: `enter`) to leave a page
  of boxes, `left` back to the question due, and the review (OpenCode `enter`, Kimi `1`; Grok has
  none) once it shows the answers given. Anything else on screen stops it,
  nothing more sent (`not_taken` once keys went in). `ok` once the log shows the question's result
  (10 s at most after the dialog closed, else `not_taken`). Audited with the call and how many
  answers, never their text; one `ptyd.log` line each, the same. The drivers read the agents'
  English screens.
- `session_history {query?, limit?, before?}` and `session_restore {id}` (user only, capability
  `session.history`; session callers get `permission_denied`; both audited): the session history
  (above), most recently deleted first, as `History {sessions: [DeletedSession {id, name, scope,
  cwd, agent?, git?, created_at, last_active_at, last_message_at?, deleted_at}], more}`; `query`
  keeps those whose name, folder path, agent or branch contains it (ignoring case), `limit`
  defaults to 100 (at most 500) and `before` continues after that id. `session_restore` answers
  the restored `SessionView` (dead), or `not_found`, or `invalid_argument` when it's listed.
- `session_import {source}` (user only, capability `session.import`) restores an archive directory
  containing a schema-3 `registry.sqlite3`, saved `sessions/` files and optional `history/` logs.
  The daemon preserves ids and metadata, refuses existing ids (in the session history too) or
  names, stages files privately,
  and inserts the records in one transaction. It publishes `created` events but starts no programs.
  Stop the source daemon before reviving imported sessions to avoid duplicate agent conversations.
- `project_relocate {from,to}` (user only, capability `projects.relocate`) updates saved folder
  and cwd prefixes after a directory move, in one transaction. Existing sessions and their
  programs stay running; an unrelated existing source folder is refused. Reconnect clients
  afterwards (an in-place daemon restart preserves programs and refreshes authenticated scopes).
- Attach stream: checkpoint (base64 screen state) + offset, then output frames and stream events
  (`resized`, `role_changed`, `title`, `cwd`, `bell`, `clipboard`, `exited`, `lagged`); the client
  sends input frames and `resize` / `promote` / `demote` / `detach`.
- Standalone terminal panes (user only, capability `terminal.pane`): `terminal_open {id, cwd,
  env, cols, rows}` starts a login shell and opens a stream; `terminal_attach {id, role, cols,
  rows}` reconnects an existing pane after an in-place daemon restart, never creates one.
  The first response is `terminal_attached {id, cwd?, pid?, role, cols, rows, checkpoint, offset}`,
  not a `SessionView`. `id` is an opaque `PaneId`, not a session id. No registry/session files,
  identity environment, session events, `running.json` entry or crash recovery are created.
  Hiding keeps the owning stream open; shell exit or closing that stream releases the PTY.
  `checkpoint` requests a fresh `resized` checkpoint without resizing or taking control.
  Handoff state version 2 preserves pane PTYs; the daemon still reads version 1 for upgrades,
  but refuses a restart target that cannot read version 2 before affecting any programs.
  A pane with no reconnected owning window is reaped after a 30-second handoff grace period.
- Self-only `Report.working_directory` (capability `session.working_directory`) is
  `{agent, conversation_id?, path}`. The daemon validates an absolute existing directory and
  keeps the last report for that agent process. `SessionView.git` uses it while that agent
  runs; `SessionView.cwd` and scope retain their terminal/folder meanings. A shell or a new
  agent process uses the terminal cwd until it reports its own context. The normal two-second
  git poll follows the selected context and publishes updates when HEAD changes. Agent
  adapters report documented root context, never inferred tool paths or a different
  conversation's newest worktree. Foreground cwd polling continues without terminal output;
  old OSC 7 reports lose priority when their process or actual process cwd changes.
- Event stream: `EventEnvelope { scope, session_id, at, event }` with `created`, `updated`,
  `removed`, `exited`, `lifecycle`, `reported`, `activity`, and `reply` (below).
- Agent replies (user only, capability `session.replies`; `control/replies.rs`,
  `integrations/output.rs`): `reply_capture {enabled}` turns capture on or off (off at every
  daemon start and restart; off forgets what was kept). While it's on, a live Claude Code, Codex,
  GitHub Copilot, Cursor, Kimi Code, Droid or Antigravity CLI session whose lifecycle turns `Done` after it was seen working has its reply
  read from the conversation log the daemon already follows for `agent_output` (Claude Code,
  GitHub Copilot and Droid: the main conversation's text after its last tool call; Codex:
  `task_complete`'s `last_agent_message`; Cursor: its transcript's text after its last tool
  call, the reasoning Cursor writes after it included; Kimi Code: the main agent's text after
  its last tool call, in a turn that completed; Antigravity CLI: what it said after its last
  tool call or wake-up), within 10 s, never twice and never for a private session:
  `AgentReply {id, session_id, agent, conversation_id?, text (≤ 32 KiB), truncated,
  finished_at}`. Replies are kept in daemon memory only (the last 200, 2 MiB of text, an
  hour), listed by `reply_list {after?}` and delivered as `reply` events only to
  subscriptions with `replies: true`. The audit log records turning capture on or off, never
  reply text; session callers, delegated callers and `rakumux-api` never see replies. OpenCode
  replies are its turn's last text block; Pi's, its turn's final response (one that stopped
  without a tool to call), keyed by its entry's `id`; Grok Build's, its text blocks since the
  last prompt or tool call (keyed by the turn's `promptId`); Amp's, its thread copy's text after
  the last tool call, keyed by the message's id. A reply's optional `position` is its turn's last
  message's in the conversation (below). **A turn that ends with the next one's start** before
  its session is seen `Done` (a prompt the agent queued or steered in during it, starting at
  once: Grok Build, Kimi Code, GitHub Copilot, Pi, Claude Code's `queued_command`; Codex's next
  task) keeps its own reply too: as the follower reads the next prompt (Codex: what resets a
  `task_complete`; Kimi Code: after a completed `turn.ended`), the reply the turn had then is
  its finished reply (`agent_output::Finished`, with when it was said and when the next turn
  began, by the log's clock), captured as that's read with `finished_at` when it was said, so
  it never answers the prompt that ended it. Only a turn read as the log grew (never one from a
  follower's first read, a conversation it switched to, or a log read again from its start or
  past a gap), and only the turn's own reply: an interrupted or failed one, or one that went on
  with a tool call (a prompt steered in between tool steps), has none, and never takes the next
  turn's. One whose end was seen (the last `Done` came after it began and before the next turn
  did: it was the newest then) is the `Done` capture's: taken as the due reply (at `Done`'s
  time) when one is due, else left (capture was off, or its wait ran out), so turning capture on
  never captures an earlier turn late; a `Done` after the next turn began is that one's. OpenCode, read from its database, gives a
  turn the next prompt ended its last text block with no tool block after it, once two reads
  agree (`opencode::turn_reply`). Never twice: a session's last 16 captured keys are kept.
- Agent conversations (user only, capability `session.transcript`;
  `integrations/transcript.rs`): `session_transcript {id, after?, max_bytes?}` reads a live
  session's agent conversation on demand, nothing kept in memory, from the log or database the
  daemon already follows: `TranscriptPage {agent, conversation_id, messages, cursor, more}`.
  A message is `{id, position, role (user | assistant | tool), at?, parts}`; parts are
  `text`, `reasoning`, `tool_call {call_id?, name, input}` and `tool_result {call_id?, output,
  error?}`, each cut at 64 KiB (`truncated`). Claude Code and Codex: one message per log line at
  its byte offset (the cursor is the next offset; prompts without the agents' insertions,
  subagents' and meta entries left out; Claude Code's human `queued_command` attachments, what
  was typed while a turn ran, are prompts, its other queued input isn't; its
  `<pasted_content id="…">` blocks, a paste of several lines, are the user's text in place). Kimi Code: the same,
  one message per record of the main agent's `wire.jsonl` (what the user typed, steers too;
  Kimi's reminders left out). GitHub Copilot: one
  message per event of its main agent at its byte offset, with the event's id; it rewrites its
  log when a turn is taken back, so the cursor names the file read (`key`) and another file is
  read from its start. Grok Build: one message per `updates.jsonl` line at its byte offset, a
  tool's result its update with a `status`, prompts Grok wakes itself with left out. OpenCode: rows changed since a `(time_updated, id)`
  watermark, OpenCode 2 one message per reply block (`seq × 1024 + block`), 1.x one per piece.
  Pi: one message per entry of its conversation file at its byte offset (a `!` command the user
  ran is theirs: a `bash` call and its output; Pi's system prompt, extensions' context and
  summaries left out).
  Cursor: one message per transcript line at its byte offset (prompts inside their
  `<user_query>`, the agent's text and tool calls; no tool output, ids or times), the cursor
  never past a final `turn_ended` line, which Cursor drops when it writes the file whole.
  Droid: one message per session-file line, at its offset past the file's first line (which
  Droid rewrites in place when it names the session), its hook rows and notices left out.
  Amp: one message per line of its plugin's thread copy, at its byte offset (Amp's notices and
  turn ends left out). Antigravity CLI: one message per step of its `transcript_full.jsonl` at
  its byte offset, each tool call named by its result's step (`p + 1 + n`; its log names no
  calls), what wakes it left out.
  About 512 KiB of log is read per request (at most 2 MiB); `more` says ask again. A cursor of
  another conversation reads the current one from its start. With `subagents: true` (capability
  `session.transcript.subagents`; a daemon without it ignores the flag) the conversation's
  subagents come too, after the main conversation and within what's left of the budget, each
  message marked `subagent: {id, call_id?, label?}` (`integrations/subagents.rs`): Claude Code's
  `<conversation>/subagents/agent-<id>.jsonl` (sidechain entries; the call, description and
  agent type from `agent-<id>.meta.json`), OpenCode's child sessions (and theirs, linked to the
  `task` call that names them) and GitHub Copilot's subagent events in its own log (by
  `agentId`, linked by `parentToolCallId`). Their ids start with the subagent's, their parts are
  cut at 16 KiB, at most 128 subagents are read (the most recently changed), and each gives at
  most 2 MiB of text over the conversation's reads (`SubagentCursor.bytes`); the cursor keeps
  where each was read to (`TranscriptCursor.subagents`). Read so, a Claude Code subagent started
  in the background ends with its call's result: its `<task-notification>` (failed unless
  `completed`), not the acknowledgement it got when it started.
- **Heartbeats** (capability `heartbeats`; `session_core::heartbeat`, `control/service/heartbeats.rs`,
  `control/schedule.rs`): tasks the daemon runs on a clock. A heartbeat is `{id, scope, name,
  agent?, command, prompt, schedule?, enabled, awaiting_approval, created_by, created_at,
  updated_at, next_run_at?, runs, last_run?}`; `schedule` is `every {minutes}` (5 minutes to a
  week, counted from the last due time), `daily {at: "HH:MM"}` or `weekdays {days, at}`, in this
  machine's local time (a time clocks skip runs at the first minute after it, one they repeat
  once), `unknown` from a newer Rakumux. Requests: `heartbeat_list {scope?}`, `heartbeat_get
  {id}`, `heartbeat_create {scope?, name?, agent?, command?, prompt?, schedule?, by_agent?,
  enabled?}`, `heartbeat_update {id, name?, agent?, command?, prompt?, schedule?, by_agent?}`,
  `heartbeat_run {id, by_agent?}` (a run now, paused or not, answered with its `Session`; any
  caller, `by_agent` kept for compatibility and changing nothing since 0.1.88), and, user only, `heartbeat_enable {id, enabled}` and `heartbeat_delete {id}`
  (its runs, and the sessions they started, stay as plain sessions). **A run's sessions**
  (capability `heartbeats.sessions`): a session a run's session creates, or one created by a
  session that belongs to a run, belongs to that run (`SessionView::heartbeat_run`, recorded as
  it's created in `heartbeat_run_sessions`, so restarts keep it; a deleted one's row goes with it,
  and restored it's a plain session, as a run is). Such a creator naming no folder may give a
  `cwd` outside its own when it's in a linked worktree of the repository its folder is in
  (`git::repository`: the same common git dir, read from `.git` files), which is then the new
  session's folder; anywhere else stays `out_of_scope`. When a run goes to the session history
  (deleted, or past the newest 10), those of its sessions that have ended go with it, audited as
  the daemon's; live ones stay, still the run's, and follow once they've ended, at their
  heartbeat's next run (`trim_runs`). The daemon lists them as any session; clients leave them
  out of their session lists (`SessionView::listed_by_default`): the TUI's (Heartbeats shows
  them under their run), `rakumux ls` without `--all`, and `rakumux-api`'s `GET /v1/sessions`
  (and so MCP's `list_sessions`) unless `run_sessions=true` or an exact `name`; a session caller
  of the same run (the run's session or one of its sessions) sees them in both. Ids read
  with or without their `hb_`. **The run record** (capability `heartbeats.runs`):
  `heartbeat_runs {id, limit?, before?}` (anyone who may `heartbeat_get`) answers
  `HeartbeatRunPage {runs, more}`, newest first, 100 a page by default and at most 500, `before` a
  `seq` of an earlier page: every due time and every run asked for, skipped and failed ones too,
  as `HeartbeatRunRecord {seq, run, at, session_id?, outcome, detail?, place?, status?,
  lifecycle?}`, kept as long as the heartbeat (`heartbeat_run_log`; runs listed before 0.1.83
  start it, their outcome `unknown`). `outcome` follows the run's task (`started`, then
  `task_given` or `no_agent`); `place` says where its session is now: `listed` (with its status
  and lifecycle, read when asked), `history` (deleted, as older runs are: its saved output read
  with `session_history_read {id, lines?, format?}`, user only, capability
  `session.history.read`, answered with `Read` as `session_read` reads an ended session), or
  `gone` (purged after 90 days). Without a command, a new heartbeat's (and a changed agent's) is
  the one the user last started that agent (or any) with in the folder: the newest session's
  known-agent resume command without what names its conversation (`resume::start_command`,
  the flags that shape a session kept), else the agent's name, else `claude`. **Agents' heartbeats**
  need no approval: what a session caller makes, or anything with `by_agent` (`rakumux-mcp`
  sets it, and the TUI's `Ask agent`), is on at once when it's complete and `enabled`; one that
  isn't complete, or not `enabled`, is paused with `awaiting_approval` (the name kept from
  0.1.87 and earlier, where it meant the user's approval; now: its agent is still setting it
  up), and an agent's update that leaves it complete turns it on (`next_run_at` set). An agent's
  update never pauses one, and one the user paused (not `awaiting_approval`) stays paused; the
  user's `enabled` create of an incomplete one is `invalid_argument`, and without `enabled` a
  plain pause. The first start of a daemon from 0.1.89 on turns on, once, every complete one
  still `awaiting_approval` (left so by 0.1.87 and earlier, which paused what an agent made or
  changed until the user approved it), recorded in the registry's `registry_steps`
  (`heartbeats.approval_leftovers`), so one an agent sets up later waits for its update as
  above whatever restarts. Enabling needs a command, a prompt and a known schedule (`invalid_argument` names
  what's missing), clears `awaiting_approval` and sets `next_run_at`. At most 50 heartbeats, names unique in a folder (`Heartbeat`, `Heartbeat 2`, …
  without one). **Runs**: on the control tick, an enabled heartbeat whose `next_run_at` came
  starts `<name> #<n>` in its folder as the daemon for the user (`created_by: user`, depth 0, the
  daemon's environment, a login shell with the command as its startup command and the prompt as
  its last argument, `claude --x -- "$RAKUMUX_PROMPT"`, or its option's value: the shell's
  environment has the prompt, so its length, newlines and quotes never meet the line editor
  (`session_core::commands::with_prompt`, `integrations/commands.rs` and each agent's
  `command.rs`). OpenCode, Kimi Code, Amp and Aider take none as they start (but for `opencode
  run`, `kimi -p`, `amp -x`, `aider -m`), nor does a program Rakumux doesn't know, a command of
  several (`cd web && claude`) or a login shell other than sh, bash, zsh, dash, ksh or fish:
  the prompt is then the run's sent first input). Its earlier runs whose agent waits (lifecycle idle, done or none) are
  ended first (their final screens kept, Enter resumes them); while one is working, blocked or
  unknown (still starting) the due time is skipped (`last_run.outcome: skipped`), but a run asked
  for starts beside it. The newest 10 runs stay; older ended ones go to the session history.
  The next due time counts from now, so a machine asleep (or a daemon down) through several gets
  one run. `last_run`: `started`, `task_given`, `no_agent` (the prompt never showed in 2
  minutes), `skipped` or `failed` (its session couldn't start; `detail` says why). Audited
  (`heartbeat.*`) with the id and name, never the prompt. **First input** (capability
  `session.first_input`): `CreateSession::first_input {text, submit}` is kept until an agent is
  in the session's foreground and waits at its prompt: detection reads its screen idle (or
  done), its hooks don't say working or blocked, and its screen has been quiet 1 s for an agent
  whose prompt detection reads (`detect::knows_its_prompt`) or 3 s for one whose screen shows
  none (Cursor, Droid, Amp: a quiet screen reads idle as soon as they draw anything); then it's
  typed (sent with `session_submit`'s guards when `submit`: nobody typed for 2 s, the same
  foreground, the Enter held back if a dialog opened; else typed without Enter, one line), never
  into the shell; dropped after 2 minutes. Memory only: a restart in place drops one not yet
  given. No events: clients read `heartbeat_list` again.
- **Workspaces** (capability `workspaces`; `session_core::workspace`, `control/service/workspaces.rs`,
  `control/registry/workspaces.rs`): named groups of this machine's sessions. A workspace is
  `{id (ws_…), name, created_at}`, its name one trimmed line of 1–64 characters, unique on the
  machine ignoring case, at most 100. A session is in one or in none (`SessionView::workspace`).
  Requests, for user and session callers alike (audited): `workspace_list`,
  `workspace_create {name}`, `workspace_rename {id, name}` (capability `workspaces.rename`; its
  sessions stay in it), `workspace_delete {id}` (its sessions are then in none, each published
  `updated`); `session_workspace {id, workspace?}` puts any session of this machine in one or in
  none (a session caller too, since agents organise the user's list through `rakumux-mcp`; daemons
  before this allowed a session caller only itself and no `workspace_create|rename|delete`). `CreateSession::workspace` starts a session in one; a session caller's sessions start
  in its own. A deleted session keeps its workspace in the history, so restoring it puts it back.
  Another machine's sessions are in none here (their view's `workspace` cleared, a move refused).
- Resource use (user only, capability `resources`; `resources.rs`, `procinfo/`):
  `resource_usage` answers a `ResourceSample {at_ms, machine, daemon, clients, sessions}` read
  when asked, nothing kept between requests: the machine's counters (`MachineUsage`: CPUs, busy
  and total CPU ms, memory total and available, bytes in and out on every interface but
  loopback), the daemon's process, each connected client's process once however many connections
  it holds (`ClientUsage {client, connections, process}`: the hello's client name and the peer's
  pid, `SO_PEERCRED` / `LOCAL_PEERPID`; one running inside a session is listed under it instead),
  and each live session's processes (`SessionUsage {id, processes}`: the program its terminal
  started and all its descendants from the process table, depth first, each naming its `parent`,
  at most 500). A `ProcessUsage` is `{pid, parent?, name, command (≤ 200 chars), cpu_ms,
  rss_bytes, net_rx_bytes?, net_tx_bytes?}`, all cumulative: clients divide two samples'
  differences by the time between them. Network per process is Linux only: the bytes each TCP
  socket it holds received and had acknowledged (`tcp_info` over `NETLINK_SOCK_DIAG`, which needs
  no privilege, `procinfo/tcp.rs`), sockets found through `/proc/<pid>/fd`, connections to
  loopback left out, a socket two processes share counted for the first listed. macOS gives
  CPU and memory per process (libproc, Mach time converted with the timebase) and the machine's
  counters (`host_statistics`, `getifaddrs`' 32-bit counters).
- **Compatibility**: new fields optional; enums carry an `Unknown` fallback; an op never changes
  meaning (add a new op); bump `PROTOCOL_VERSION` only for incompatible changes.

### Permissions

| Caller | How it authenticates | May |
|---|---|---|
| User (TUI, CLI outside any session) | token from `service.json` | everything |
| Session (any process inside a session, e.g. an agent) | `RAKUMUX_SESSION_ID` + `RAKUMUX_SESSION_TOKEN` | every folder of this machine: list/get/read/wait/subscribe any session (its own folder when it names none; `all` too) and list folders; create sessions in any folder, within `control::Limits` (→ `limit_exceeded`; naming none, in its own, a heartbeat run's session also in a linked worktree of its folder's repository); **drive** any other session: send keys, submit, kill, revive (never itself: `permission_denied`); report, touch, rename and pin **itself**; bind its agent's conversations to itself (`session_bind`); delete any other session of this machine, in any folder (the user's, a heartbeat run's, another session's; live or ended), into the session history, never itself (`permission_denied`); attach, answer a question dialog, read an agent's turn or chat, the session history, terminal panes, replies and managing folders → `permission_denied`; heartbeats: list, get, create (any folder, its own when it names none; complete and `enabled`, on at once, else waiting for its update) and update (never pausing one; completing one it's setting up turns it on); run any one now (paused or not); enable, pause and delete → `permission_denied`; workspaces: list, make, rename and forget them, and move **any** session of this machine into one or out of all (its own sessions start in its workspace); other machines' sessions are the user's alone |
| Delegated (the API for an agent conversation, e.g. OpenCode 2.x via `rakumux-mcp`) | user token + agent kind + conversation id | exactly what the session that bound the conversation may do; `unauthenticated` when no running session bound it |

`control::Limits` apply only to sessions created by sessions, against a runaway: depth 2 (a session
the user created is depth 0) and 10 creates per creating session per minute. How many run at once
isn't limited. `rakumux new` inside a session needs `--detach`, since sessions can't attach.

Conversation bindings (`session_bind`) live in daemon memory: the newest binding of a conversation
wins, and a session's bindings end when it exits. OpenCode 2.x runs MCP servers in a service shared by
every conversation, so the Rakumux plugin for its TUI (`integrations/open-code/rakumux-session/`,
installed with `rakumux-mcp opencode-plugin --install`) binds the conversations it shows; Pi's
Rakumux extension (`integrations/pi/rakumux-session/`, `rakumux-mcp pi-plugin --install`) binds
the one it shows, since nothing outside Pi's process names it, and the Rakumux plugin for Amp
(`integrations/amp/rakumux-session/`, `rakumux-mcp amp-plugin --install`) the thread Amp shows. For any
agent, the conversation a session named is what the daemon follows (latest output, turn, replies,
whole chat) and resumes for it: the newest it bound for that agent, else the one its hook
activity reports, else its working-directory report's (`ControlService`'s `bound_conversation`,
`resume::Context::bound_conversation`).

Mutating requests and denials are written to the audit log. Tokens give attribution and prevent
accidents; they don't stop a hostile process running as the same user.

## Data layout and schema

```text
~/.rakumux/                    ($RAKUMUX_HOME overrides)
  rakumux.sqlite3              registry, daemon only: sessions_v2, deleted_sessions, audit_log
  sessions/<id>/scrollback.ansi  saved scrollback (ANSI rows, oldest first); a deleted session's
                                 stays 90 days
  sessions/<id>/meta.json        SessionMeta {cwd, title, foreground_process, exit_code, updated_at}
  history/<id>.log               command history written by shell/rakumux-command-hook.sh
  logs/ptyd.log                  daemon log (1 MiB, rotated; level RAKUMUX_PTYD_LOG)
  logs/api.log                   log of a detached rakumux-api (RAKUMUX_API_LOG=debug: every request)
  logs/tui.log, logs/mcp.log     the TUI's and MCP server's warnings and errors (1 MiB, rotated):
                                 `session_core::logfile`
  logs/tui-input.log             terminal events read and handled, with the app's state (session-mode keys
                                 not logged): the last 500 written on quit and on `kill -USR1 <tui pid>`,
                                 every one live with `--debug`; for terminal apps that send keys unusually
  api.json                       ApiInfo {url, token, pid, version, remote_urls?} of the running
                                 rakumux-api, 0600; remote_urls: what its remote listener bound
                                 (only while one runs)
  api.lock                       flock held by the running rakumux-api (one per home)
  remote.json                    RemoteConfig {enabled, port (7337), token (26 chars a-z2-7),
                                 listen: ["ADDR:PORT"]}, 0600: remote access, written by
                                 `rakumux remote`, read by rakumux-api at start
  machines.json                  other machines (url, token, home) and the sessions listed from
                                 them (machine, local folder, last view), daemon only, 0600
  sprites.json                   your Sprite: the Sprites token, its name, machine id and home
                                 folder, 0600
  sensagent/machine-credential.json  an enrolled machine's (your Sprite's) secret, its machine id and
                                 account, 0600: written by the machine that enrolled it
  config.json                    Config (below)
  config.json.lock               serializes private configuration writes
  running.json                   {"sessions": [ids]}: sessions running now, revived by the next start
                                 after a crash or reboot; removed by `daemon stop`
  update_state.json              UpdateState {last_check, latest_version, pending_upgrade, install_method,
                                 notified_version, failed_version}: shared by the home's windows
                                 (see "Updates")
  usage-stats.json               opt-in anonymous usage statistics state, 0600: consent
                                 (undecided | on | off), random 128-bit install_id, bounded
                                 allow-listed event queue, daily deduplication keys, and offline
                                 CLI subcommand counts (`tui/src/usage/`, `rakumux usage-stats`,
                                 Settings → Share anonymous usage statistics)
  usage-stats.json.lock          serializes usage-stats.json updates across TUI and CLI invocations
  session.json                   auth SessionRecord {session_id, token, email} (Clerk; deferred, unrelated to Rakumux sessions)
  sensagent/                     the account service (`rakumux status-service`): credentials/
                                 (the sign-in, 0600), status/ (descriptions and sharing consent,
                                 SQLite; titles.json: the title it last gave each session;
                                 titled-chats.json: the chats whose automatic title was
                                 made, by session;
                                 chats.json; replies.json: replies typed in or decided
                                 here, where each still going in went, answers to questions
                                 handed to the daemon, and reports not yet taken;
                                 new-sessions.json:
                                 new sessions from rakumux.com started or decided here and
                                 reports not yet taken; session-deletions.json and
                                 session-renames.json: the same for sessions deleted and
                                 renamed from rakumux.com; heartbeat-actions.json and
                                 session-moves.json: the same for heartbeat actions and
                                 sessions moved to another workspace; workspace-changes.json:
                                 for workspaces renamed or deleted), machine.json (this
                                 machine's feed name and id), paired-devices.json (the devices
                                 that sign what rakumux.com asks of it, 0600),
                                 signed-commands.log (what became of each signed
                                 command, 0600), its registration
                                 and private socket
  uploads/<reply id>/            0700: files attached to feed replies (0600), fetched by the
                                 account service and typed to the agent as paths; kept 7 days
~/.rakumux/run/                ($RAKUMUX_HOME/run), 0700: the same from every login
  service.json                   Registration {instance_id, pid, protocol, version, socket, token}, 0600
  service.lock                   flock held by the running daemon (kept across a restart in place)
```

- **Registry** (`ptyd/src/control/registry.rs`, WAL with `PRAGMA synchronous = NORMAL`; shutdown
  checkpoints durably): `sessions_v2(id, scope_root, name, cwd,
  launch_json, resume_json, created_by_json, parent_id, depth, agent_json, reported_json, exit_code,
  created_at, last_active_at, ended_at)`, index `(scope_root, last_active_at DESC)`;
  `audit_log(id, ts, scope_root, caller, method, target_session_id, decision, detail)`, pruned to
  30 days (allowed routine activity/working-directory-only `session.report` hook heartbeats aren't
  audited); `projects(path, added_at, last_used_at)` and a `pinned` column on `sessions_v2`;
  `session_places(session_id, path, git_json, last_at, edited)`, created when missing (a session's
  places, replaced together, deleted with it); `session_last_message(session_id, at)`, created
  when missing (`last_message_at`, saved once it moved on a minute, deleted with its session);
  `deleted_sessions` (`sessions_v2`'s columns plus `deleted_at`, `view_agent_json`, `git_json`),
  created when missing: the session history, which a deleted session's places and last message
  rows go on serving until it's restored or purged (90 days); the loaders skip them meanwhile.
  `heartbeats(id, scope_root, name, agent, command, prompt, schedule_json, enabled,
  awaiting_approval, created_by_json, created_at, updated_at, next_run_at, runs, last_run_json)`
  (unique `(scope_root, name)`), `heartbeat_runs(session_id, heartbeat_id, run, started_at)`
  (a listed run; its row goes with its session's delete), `heartbeat_run_sessions(session_id,
  heartbeat_id, run, run_session_id)` (a listed session that belongs to a run; its row goes with
  its session's delete and its heartbeat's) and `heartbeat_run_log(seq, heartbeat_id,
  run, at, session_id, outcome, detail)` (every run, kept until the heartbeat is deleted), and
  `registry_steps(name, done_at)` (one-time changes already made, `Registry::take_step`), created
  when missing.
  `workspaces(id, name, created_at)` (unique `name`) and `session_workspaces(session_id,
  workspace_id)` (a session in none has no row; kept while the session is in the history,
  removed with the workspace or when the session is purged), created when missing.
  `PRAGMA user_version = 3` (schema 2 is migrated in place, `projects` backfilled from session
  scopes); the 0.5.x `sessions` table is dropped on first open. Live
  state (terminal ids, session tokens) is in daemon memory only.
- **Config** (`tui/src/app/config.rs`): `Config {anthropic_api_key, openai_api_key,
  ai_primary_provider, openai_model}` plus `sessions {rakumux_key ("ctrl+\\"; an older
  `prefix_key` other than "ctrl+b" still counts), cycle_keys (["alt+up", "alt+down"]),
  cycle_keys_in_session (false), tips (true: a tip in the footer; saved only when false),
  icons ("plain" | "emoji" | "nerd":
  the folder and branch marks), welcome_seen (false: the welcome tour shows on startup until
  its "Don't show this on startup" box is ticked), phone_offer_seen (false: "Use Rakumux from your
  phone?" was asked; it's asked once, when Tailscale runs here and `remote.json` doesn't exist yet),
  auto_update (true: new releases install by themselves and the UI reloads, the server and
  its services restarting in place with it, once idle, see
  "Updates"; Settings → Update automatically; only false is written), sidebar_width (dragged divider),
  feed_width (the docked drawer's width, set by dragging the line left of it; left out until
  dragged), sprite_folders (folders whose new sessions run on your Sprite), sprite_env_copy
  ({folder path: bool}: whether its `.env` files are copied to your Sprite; asked once),
  stacked_list_percent (the list's share of the height on narrow screens, set by dragging the
  divider under it, so the split follows a phone keyboard coming and going;
  left out until dragged), session_order ({folder path: [session ids]}: the list order set by
  dragging or `J`/`K`; left out when empty), section_order ({"app:<name>" | "status:<status>" | "pinned":
  [session ids]}: the same under the App and Status tabs, and one for the Pinned tab, each its own; left out when
  empty),
  terminal_panel ("below" | "beside": where `T` opens the terminal panel, as `|` or `-` last
  placed it; left out while "below"), workspace (the view the list shows: a workspace's id,
  `unassigned`, or left out for All)}`. The folder filter isn't saved; the
  `selected_projects` of 0.6 previews, and the `remote_replies` and `remote_sessions` switches of
  0.1.32 and earlier, are ignored and dropped on the next save.
- **Environment** injected into every session: `RAKUMUX_SESSION_ID`, `RAKUMUX_SESSION_TOKEN`,
  `RAKUMUX_SOCKET`, `RAKUMUX_BIN`, `TERM=xterm-256color`, `COLORTERM=truecolor`, and into a
  heartbeat's run `RAKUMUX_PROMPT` (never another session's). Other variables:
  `RAKUMUX_HOME` (isolated data dir; tests), `RAKUMUX_PTYD_BIN` (daemon binary),
  `RAKUMUX_PTYD_LOG` (log level), `RAKUMUX_API_BIN` (the `rakumux-api` binary
  `rakumux-mcp`, `rakumux remote` and the TUI start), `RAKUMUX_API_LOG`, `GW_TUI_BIN` / `GW_PTYD_BIN` (launcher overrides),
  `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` (AI naming fallbacks), `DO_NOT_TRACK` /
  `RAKUMUX_USAGE_STATS=0` / `CI` (disable opt-in usage statistics and its prompt),
  `RAKUMUX_POSTHOG_API_KEY` / `RAKUMUX_POSTHOG_HOST` (optional PostHog ingest key and host for
  opt-in usage statistics; baked into release builds via `option_env!`), `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
  `COPILOT_HOME`, `XDG_DATA_HOME`, `FACTORY_HOME_OVERRIDE` (where the daemon looks for agents'
  conversations, `resume.rs`).
  Sessions the daemon revives by itself get the daemon's environment (the one the client that
  started it had). The client's multiplexer's variables (`TMUX`, `TMUX_PANE`, `STY`) never reach a
  session (it isn't in one: told it is, Claude Code wraps its OSC 52 copy for it, which the
  session's terminal drops). Agents' markers never reach a new session (`integrations/environment.rs`), nor
  GitHub Copilot's git settings (`GIT_EDITOR`, `GIT_CONFIG_*`, no prompts) from an environment it
  made (`COPILOT_CLI=1`).

## Call stacks

### Launching the TUI

1. `rakumux.sh` (input: CLI args) resolves both binaries and execs `tui --ptyd-path <path>`.
2. `tui/src/main.rs` → `cli::dispatch` returns `None`; with `--new-server`, `cli::new_server`
   replaces the running daemon first (in place; an older one is stopped after asking) or starts
   one → TUI setup (raw mode, alternate screen) and first paint.
3. In the background: `Client::connect(ClientConfig { client_name: "tui", spawn: true, … })`. It
   connects to the daemon registered in `~/.rakumux/run` (or, when none answers there, one an
   earlier build registered under `$XDG_RUNTIME_DIR/rakumux`: `Layout::legacy`). Only if no daemon
   answers does it spawn `rakumux-ptyd serve` detached, wait up to 2 s for `service.json` and the
   socket, and complete the hello.
4. `add_project(launch folder)`, `projects()`, then `subscribe { all: true }` and
   `list_all(include_dead)` (capability `sessions.all`); a daemon without it gets
   `subscribe(scopes)` + `list_in` of every folder `projects()` returned, and one without
   `projects` `list(scope)` of the launch folder. The list keeps every folder's sessions and the
   folder filter narrows them locally (no resubscribe). The most recent session is selected and
   attached as observer (`attach`); `TerminalView::reset` applies the checkpoint, then output frames
   are fed as they arrive. Every resync (reconnect, `Ctrl-r`) does the same.
5. The event loop (`tokio::select!` over terminal input, the attach stream, the event stream and
   timers) updates `App` state; `ui.rs` + `components/` + `terminal_view` + `layout` + `help`
   render it.

### Interacting with a session

1. List focus: keys go to the app handlers, which call `SessionApi` (create, rename, delete, revive,
   …) and update state; `Option`/`Alt`+`↑`/`↓` cycles sessions (in session mode too when
   `sessions.cycle_keys_in_session` is on).
2. Enter sends `StreamCommand::Promote`; the TUI becomes controller and resizes the PTY to its pane;
   other attached clients get `role_changed`.
3. Session mode: keys pass through `terminal_view::key_to_bytes` (mode-aware) to
   `AttachSender::input`, except the Rakumux key (`Ctrl-\`), which demotes and switches to
   Rakumux mode (and the cycle keys when `cycle_keys_in_session` is on).

### A CLI command

`rakumux ls` → `rakumux.sh` → `tui` → `cli::dispatch` → `Client::connect` (user auth, spawn on
demand) → `SessionApi::list(ScopeRoot::resolve(cwd))` → text or JSON on stdout; exit code 0/1/2.

### Inside the daemon

1. `server` accepts a connection (thread per connection), checks the peer UID, reads `hello` →
   `Control::authenticate` → `Caller` (user or session).
2. Requests → `Control::handle` → registry + policy + `TerminalHost` calls → `Response`.
3. `attach` → `Control::prepare_attach` (permission, live terminal) → `TerminalHost::attach` →
   `attached` + stream. `subscribe` → `Control::subscribe` → `EventEnvelope` frames.
4. Per terminal: reader thread → actor (responding emulator; query replies go back through the
   writer thread) → fan-out to attachments; periodic scrollback snapshots coalesce onto a shared
   `ptyd-persist` background thread (exit and shutdown saves remain synchronous and `fsync`ed), and
   `running.json` writes coalesce onto `ptyd-running` off the control state lock; `HostEvent`s →
   control thread → `detect::detect`, lifecycle, events. The control thread (`control/host_events.rs`)
   ticks every 250 ms however many events keep coming (the git poll, due heartbeats, first
   inputs, quiet sessions' replies and places), and of the events waiting, a terminal's output
   event is passed over when a later one of that terminal waits too (one look at the latest
   screen does for both; every other event is applied, in order). Handling one event or tick
   for 50 ms or more is logged (`control: slow …`).
5. `session_wait` waits on its own session only: woken when that session's view is refreshed
   (and every 250 ms), never by another session's output; it reads the view kept in memory, not
   the registry, and an output wait reads the screen without the state lock.
6. `tui/crates/ptyd/tests/runtime_load.rs` (ignored; `--ignored --nocapture`) measures a busy
   machine through the real binary: 30 sessions, 10 stand-in agents growing 8 MB conversation
   logs, 4 stand-in Codex sessions, 10 waiting callers; it prints how late events are handled,
   how long `session_get`/`session_list` take and the daemon's CPU. `RAKUMUX_LOAD_PTYD` runs
   another build to compare.

### An agent inside a session

`rakumux session report --state done --text …` → `$RAKUMUX_BIN` → `tui` → `cli` →
`Client::connect` (`AuthMode::Auto` picks session auth from the environment and uses
`RAKUMUX_SOCKET`) → `session_report` → control layer checks "self only", stores `reported`,
writes the audit entry and publishes a `reported` event → every TUI watching the scope updates.

### An agent through MCP

Agent → `rakumux-mcp` (stdio JSON-RPC, `tools/call read_session`) → `tools` resolves the
`session` argument (id, else name) → `client` reads `api.json` (health-checks the pid, or runs
`rakumux-api --detach`) → `GET /v1/sessions/{id}/content` with the bearer token and, when the
agent runs in a session, `X-Rakumux-Session-Id`/`-Token` → `rakumux-api` checks `Host`,
`Origin` and the token → `daemon` picks the client for that identity (`spawn_blocking`) →
`SessionApi::read` → daemon policy and folder (scope) checks → `ReadResult` → JSON →
`rakumux-mcp` sanitizes, caps and wraps the text in `<rakumux-output nonce=…>` → tool result
(structured content + text).

### A phone through remote access

`rakumux remote on` (`tui/src/cli/remote.rs`), or the one-time offer in
the TUI (`app/phone_access.rs`, through `remote_access::PhoneAccess` off the UI thread) →
`remote_access::enable` → `remote.json` `enabled` (new token if none) → SIGTERM to `api.json`'s pid
if that process is `rakumux-api`, wait → `rakumux-api --detach` → `server::serve` →
`remote::plan` (`session_core::tailscale::addresses`: `getifaddrs`, the Tailscale ranges on
Tailscale's interface; or `listen`) → binds the remote listener next to 127.0.0.1 → `api.json`
`remote_urls` → the URLs (MagicDNS name first, from `tailscale status --json`), the token and
`rakumux://connect?url=…&token=…`, shown as a QR code (`qr.rs`) by `rakumux remote pair` and
the TUI's pairing dialog; the app scans it. (The TUI does the `--detach` at startup when remote
access is on and no API runs; `remote_access::pairing` restarts an API that has no remote listener
once Tailscale has an address.) The app → `GET /v1/sessions?all=true` with `Authorization: Bearer <remote
token>` → `routes::handle(Listener::Remote)` → `guard::check_remote_bearer` +
`refuse_identity` → `Identity::User` → `SessionApi::list_all`. Opening a session →
`GET /v1/sessions/{id}/attach?role=controller&cols=&rows=` → `SessionApi::attach` (errors are JSON
before the upgrade) → 101 → `streams::run_attach`: a thread moves the blocking `AttachStream` onto
a channel; `attached` (checkpoint) first, output as binary frames, input and `resize`/`promote`/
`demote`/`fit` back as `StreamCommand`s, a ping every 30 s; closing the socket detaches.
`GET /v1/events` → `SessionApi::subscribe {all: true}` → `EventMessage`s.

### Restart in place

`rakumux daemon restart` → `SessionApi::restart_daemon(binary)` → server: user only,
`handoff::check_target` (`binary handoff-versions`), stop accepting, answer `ok` →
`Control::handoff` (tokens, spawn environments, bindings; registry closed) → `TerminalHost::handoff`
(each actor stops its reader, takes in what it read, and returns an inheritable PTY descriptor, its
screen checkpoint and history) → `Claim::hand_off` (socket and lock descriptors) →
`handoff::write_state` (unlinked 0600 file) → `execv(binary, serve --handoff-fd N)` → the new image
`registration::reclaim` (same instance id and token), `Host::adopt` (emulators restored, waiters
reap children that exited meanwhile), `ControlService::open_after_handoff` → serve. Clients
reconnect; `wait_for_restart` in the CLI and the TUI's reconnect (250 ms, then backing off) find the
new image because the socket stays bound throughout.

### Revive after a reboot or a crash

The daemon starts with every stored session `dead`, then revives those `running.json` lists
(`Control::revive_interrupted`, audited as `rakumux-ptyd`) with their resume commands. Others stay
dead: selecting one shows its saved scrollback (`session_read`); Enter → `SessionApi::revive` → the
control layer spawns a terminal with the same id, cwd and launch spec, a fresh environment snapshot
and token, and the resume command as startup input → the TUI attaches.

### AI naming

Signed in with the account's AI session titles on, the account service names sessions (component
10) and the TUI's own naming waits (`App::titles_on`). Otherwise, when a session with a generated
name first goes `idle` or `done`, the TUI reads `~/.rakumux/history/<id>.log` and the visible
screen (`session_read`), calls `naming::suggest_session_name` (the API keys in `config.json`),
and renames the session if a name comes back.

### Updates

`rakumux.sh` runs `shell/gwr/check-updates.sh` silently in the background (at most daily). The
TUI checks for itself (`app/auto_update.rs`): every minute each window reads the home's
`update_state.json`; once its `last_check` is an hour old, one window asks `UpdateService::check`
off the UI thread (the GitHub release, or the npm or Homebrew channel; a source build asks
GitHub too, only to say a release is out; never a prerelease) and records a newer release
there, where the other windows find it. A recorded release stays after a window installs it, so
windows still on the older one learn of it; each compares it with its own version and ignores
one that isn't newer, and goes by its own installation (`UpdateService::method`), never by the
one that found it. A check that can't be made (offline) is quiet and tried again an hour later.
**Automatic updates** (`sessions.auto_update`, on by default; Settings → Update automatically):
a binary install (`install.sh`) installs a newer stable release without asking, through the same
path as `U`, so only a signed release: binary installs fetch the official GitHub release,
verify its signature (`updater/signature.rs`: `checksums.txt.minisig`, minisign, by a key built
in from `install/release-keys.pub`, its trusted comment naming that version; missing or invalid
refuses the update, changing nothing, and an automatic one counts as a failed install; see
"Signed releases" in `install/AGENTS.md`), then SHA-256 and binary versions, reject unsafe
archive paths/links and custom install files, and atomically exchange
staged/installed folders (`renameat2` on Linux, `renamex_np` on macOS) under the install's lock
(`.rakumux-update.lock`): another window finding it held (`UpdateBusy`) says nothing and tries
a minute later, when its install finds every binary already at that version and changes
nothing. Unwritable or unsupported installs fail without changing the old bundle; the window
says so once (`Couldn't update to X: …`; an unwritable one, as `install.sh` put in root's
`/usr/local` before 0.1.43, names the installer, which moves it to `~/.local` when run again) and doesn't try that version (`failed_version`) again
until the next check finds it. Installed, the window reloads through the new launcher
(stripping `--new-server`) at a safe moment: Rakumux mode, no dialog, half-typed filter
or pending key, no terminal panel shell (a reload ends it), and no key, click, paste or focus
for 60 s. Until then the footer says `Updated to X · reloads when idle (R now)`; `R` reloads at
once. **One restart for both**: a reload into an installed update (this, `R` while one waits,
or `U`'s) passes the hidden `--after-update` (`restart.rs`; never repeated by a later reload),
and the new UI, once connected, restarts a server of another version in place with its own
`rakumux-ptyd` (`App::server_after_update`; only with `daemon.restart`, so sessions keep
running), then the account service and the local API as `S` does; a server already on its
version (another window's reload restarted it) is left alone. **The update modal**
(`App::prompt_update`, the `U` dialog opened by itself, `UpgradeDialog::prompted`): in Rakumux
mode with nothing else open, a newer release this window won't install by itself (the setting
off, a failed install, npm, Homebrew) opens it with what's new (the release's GitHub notes,
`UpdateService::release_notes`, Markdown) and `Update now` (installed, then the one restart) or
`Later` (Esc too); a release automatic updates installed opens it as `Updated to X` with `Restart
now` or `Later` (left open, it doesn't hold back the idle reload). `Later` is kept per version in
`update_state.json` (`dismissed_version`, `dismissed_installed`), and the modal opens once per
version in a run. A signed-in window also learns of a release from rakumux.com as it's published
(`FeedPage.release`, component 10; `App::release_known` records it for the home's windows); every
window checks GitHub hourly (`CHECK_EVERY_SECS`). Otherwise (the
setting off, a failed install, npm, Homebrew, a source build) a newer release is told once per
version (`notified_version`, shared by the windows), as a footer message, then as the footer's
quiet line while it has nothing else to say: `Update X available · U to install`, `…: npm
install -g rakumux@latest`, `…: brew upgrade rakumux` (their package manager is never run by
itself), or, for a source build, the message alone, `…: rebuild your checkout` (its version
says nothing). `U` (Shift+U) and Settings → Update still check and install after the user
confirms (npm and Homebrew through their package manager); success reloads at once. Source
builds are never overwritten. Version probes use an isolated environment/home. On a protocol mismatch the TUI
asks before restarting it, and when a compatible daemon from an older build lacks features the TUI
shows (capabilities `session.git`, `projects`, `session.pin`, `sessions.all`, `terminal.pane`,
`session.working_directory`, `session.agent_output`, `session.user_prompt`, `session.turn`,
`session.replies`, `session.transcript`, `session.places`, `resources`, `session.history`,
`session.submit.blocked` (replies typed into an agent at work), read with
`SessionApi::daemon_capabilities`) it says what's missing
and offers a restart: in place when the daemon has `daemon.restart` (sessions keep running;
`y`/Enter), otherwise by stopping it (`y` only, since running sessions end).

### Auth (deferred)

`tui/src/auth` (`AuthService`, `ClerkApi`, `FileStore`) is compiled but disabled
(`FeatureFlags { auth: false }`); see `auth/AGENTS.md`.

## Glossary

- **Session**: a folder + a terminal; durable record in the registry, live terminal in the daemon.
- **Folder** (scope, scope root; `project` on the wire): the directory a session was started in;
  the TUI shows all folders, grouped, and the folder filter narrows them; agents list their
  own unless they name another.
- **Folder filter**: the Repos tab's filter (`▤ Repos ▾`, `▤ web ▾`, `▤ 3 folders ▾`)
  and the Folders modal it opens; local to one window and not saved.
- **List tabs** (`app/grouping.rs`, `Grouping`): the session list's top row, Workspaces, Status,
  and Agent: three ways of showing the sessions. They decide
  the list's sections (per workspace, per status, per agent or app) and the
  one filter that applies; each keeps its own filter while another is active;
  none is saved, and every start (a restart or a UI reload) opens Status. Pinned sessions always
  appear at the top of every tab in a collapsible `Pin` section (`Section::Pin`) and are omitted
  from their regular section below. (The Folders grouping
  of 0.1.48 and earlier, `Grouping::Folder`, is no tab now; its order is the session tab bar's.)
- **Section bar**: a section's header in the list (a status's, a repository's, an agent's): a
  bar on a background of its own; a click or tap on it, or Space on it, collapses its sessions
  under it and opens them again.
- **Left column** (`app/left.rs`, `LeftTab`): Master detail's column, with three tabs fixed at its
  top as its header, a level above the list tabs: **Workspaces** (`LeftTab::Sessions`: the list with its own
  sub-tabs beneath; it names the workspace shown and opens the menu of them), **Inbox** and **Heartbeats**, which go across workspaces. What its
  tab shows has Rakumux mode's keys. Every start shows Workspaces.
- **Drawer** (`app/drawer.rs`): rtop, beside the sessions: a pane on the right in Master detail, a
  tab in Tabs, the screen on a phone. It takes Rakumux mode's keys from the left column while
  focused. Hidden at every start; never opens by itself.
- **Inbox** (`app/feed`, `f`; the feed in code, contracts and on the wire): what agents said,
  across sessions and machines: the left column's Inbox tab.
- **Heartbeats** (`app/heartbeats.rs`, `B`; Beats in code): the left column's Heartbeats tab.
- **Pin**: a user mark that places a session in the `Pin` section at the top of every tab (and
  shows `★` before its name in the list).
- **Workspace**: a named group of this machine's sessions (`workspace_*`); the list shows every
  session (All workspaces), one workspace's, or those in none (No workspace), picked in the menu of
  the left column's Workspaces tab.
  `w` switches, adds, renames or deletes one; `W` moves a session.
- **Session order**: where the user put each session in the list (drag, `J`/`K`); a TUI setting,
  not part of the registry.
- **Git context**: a session's branch, linked worktree and repository name, read from `.git` files
  (never `git`).
- **AI title**: a session's name when the account service gave it (once per session, or when
  asked with `s`/↻); a name the user gave is never replaced automatically.
- **Place**: a git working tree (main checkout or linked worktree) where a session's agent
  changed files, as its conversation shows; listed under the session's row (`e`).
- **Reply** (agent reply): what an agent said when it finished a turn, captured by the daemon
  only while the status service has reply capture on, for the **feed**: the replies of the
  account's machines, kept on rakumux.com 7 days (90 with Pro) for every signed-in account.
- **Chat** (transcript): an agent conversation's messages in order (prompts, text,
  reasoning, tool calls, tools' output), uploaded the same way; a reply read whole in
  the feed shows its turn from it.
- **Reply written back** (`FeedReply`): what the user wrote back to a feed entry, typed into
  the entry's session on its machine once its agent waits, or while it works when it takes
  what's typed during a turn (mid-turn); with the entries that answer them
  they make a **thread**.
- **New session from rakumux.com** (`NewSessionAsk`): a session the user asked a machine for
  on rakumux.com, in a folder it lists there (by name), a shell or one named agent with the
  arguments the user wrote; started by that machine's account service, signed in.
- **Daemon** (`rakumux-ptyd`): the single per-user server owning every session.
- **Client**: anything connected to the daemon (TUI, CLI call, agent, `rakumux-api`).
- **External API**: `rakumux-api`, HTTP on 127.0.0.1 over the daemon; found through `api.json`.
- **Remote access** (phone access in the TUI): the API's remote listener (Tailscale addresses, port
  7337) for the phone app, paired by scanning a QR code of the `rakumux://connect` link;
  opt-in with `rakumux remote on` or the TUI's one-time offer (`remote.json`), admitted by the
  remote token, always the user.
- **Machine**: another computer running Rakumux whose sessions this daemon lists and uses
  (`machine_add`); a session there shows `☁` before its name.
- **Sprite**: a Fly.io VM that pauses when idle; with your own Sprites token, Rakumux sets one
  up as a machine (`rakumux sprite connect`, the `☁ Sprite` toggle).
- **MCP server**: `rakumux-mcp`, the tools coding agents call to see and drive sessions (one
  agent prompting the agents in other sessions); a client of the external API.
- **User caller / session caller**: a client authenticated with the daemon's user token, or with a
  session's own id + token (from inside that session).
- **Controller / observer**: the one attachment that sends input / any other read-only attachment.
  The terminal size follows the window being used (see "Terminal size across windows").
- **Checkpoint**: bytes that bring a fresh emulator to the current screen; sent on attach and
  resize.
- **Status**: live / exited / dead. **Lifecycle**: working / blocked / done / idle / unknown / none.
- **Report**: what a session says about itself (`session_report`): state, text, result, agent
  identity, resume command.
- **Session history**: deleted sessions, kept 90 days on this machine (`deleted_sessions`, saved
  output) and brought back dead with `session_restore` (`H`, Settings → Session history,
  `rakumux history` / `rakumux restore`).
- **Revive**: a new terminal for a dead or exited session; **resume spec**: the command it runs
  (`known_agent`, `reported_by_agent`, `startup_command`) or types (`last_command`).
- **Restart in place**: the daemon execs a new binary in the same process and keeps every running
  program (`handoff`).
- **Recovery**: reviving, at the next start, the sessions that were running when the daemon ended
  without being stopped (`running.json`).
- **Registry**: the daemon's SQLite database. **Registration**: `service.json`, how clients find
  and authenticate to the daemon.
- **Rakumux key**: `Ctrl-\` by default; the one key a session never receives. It switches from
  session mode (keys go to the program) to Rakumux mode (keys drive Rakumux; the session is
  previewed). `rakumux attach` uses it as its prefix.
- **Layout**: Master detail (`sidebar`, default: list left, detail right; on narrow windows the
  list stacked above the detail in Rakumux mode) or Tabs (`tabs`, tab bar on top). Not saved:
  every start opens Master detail. On phones Master detail is the list, then a session under
  tabs, and Tabs the tab bar over the session. The drawer (rtop) docks on the right
  in Master detail and is a tab in Tabs.
- **rtop** (`t`): what the machine, Rakumux's own processes and every running session's
  processes use (CPU, memory, network), from `resource_usage`, as graphs over time in the drawer;
  kept in this window's memory for about five minutes. On rakumux.com the same tab shows every machine of the
  account, from the account service's uploads (component 10).
- **Contracts**: the crate types and traits that define the architecture.

## Using Rakumux

| Command | Purpose |
|---|---|
| `rakumux` | TUI for the current folder |
| `rakumux new [--name N] [--cwd P] [--cmd C]... [--detach] [-- ARGV...]` | Create a session and attach |
| `rakumux ls [--json] [--dead] [--folder DIR]... \| --all` | Sessions of this folder, of the given folders, or of every folder (`--dead` includes dead ones; `--project` is a hidden alias of `--folder`; `--json` gives each session `folder` next to `scope`). The sessions heartbeat runs started are left out, but for the caller's own run's; `--all` lists them, its RUN column naming each one's heartbeat and run |
| `rakumux attach <name\|id>` | Full-screen attach (prefix `Ctrl-\`: `d` detaches, `>`/`<` switch session, `n` new session) |
| `rakumux rename [<name\|id>] <new name>` | Rename (defaults to the current session) |
| `rakumux pin <name\|id>` / `rakumux unpin <name\|id>` | Pin (to the Pin section at the top of every tab) / unpin |
| `rakumux kill <name\|id> [--tree]` / `rakumux rm <name\|id>` | Terminate / delete (into the session history, 90 days); a name is looked up in the current folder, an id in every folder. Inside a session `rm` deletes any session but its own |
| `rakumux heartbeat ls [--json] [--folder DIR \| --all] \| show <name\|id> \| runs <name\|id> [-n N] [--json] \| add [NAME] (--every 30m \| --daily HH:MM \| --days mon,fri --at HH:MM) [--agent A] [--command C] [--prompt P \| -- PROMPT] [--paused] \| update <name\|id> … \| enable \| pause \| run \| rm <name\|id>` | Heartbeats: tasks run on a clock (`add` enables one that has a prompt and a schedule; `enable` turns a paused one on; `run` starts a run now; `runs` lists every run, newest first, with where its session is, and under it the sessions it started (`--json`: each run's `sessions`)). Inside a session `add`, `update` and `run` work without the user's approval, so an agent needs no MCP (`$RAKUMUX_BIN heartbeat update hb_… --prompt … --every …`): one it adds complete is on at once, one it adds without its prompt or schedule turns on once its `update` saves them |
| `rakumux workspace ls [--json] \| add NAME \| rename <name\|id> NAME \| rm <name\|id> \| move <session> (<workspace> \| --none)` | Workspaces: list them with their sessions' count (and how many are in none), make one, rename one, forget one (its sessions are then in none), move a session into one (made when there's none of that name) or out of any. Inside a session every one works the same: an agent organises any session of this machine |
| `rakumux history [QUERY] [--json]` / `rakumux restore <id\|name>` | Deleted sessions, most recently deleted first / bring one back into its folder, dead (`attach` or Enter revives it); a name only when one deleted session has it |
| `rakumux folders [--json]` / `rakumux folders add\|rm <dir>` | List folders / add one / forget one without sessions (`projects` is a hidden alias; `--json` prints `{"folders": [...], "projects": [...]}`, the same list twice) |
| `rakumux --new-server` | Replace the running daemon with this Rakumux's (in place: sessions keep running), or start one; then the TUI |
| `rakumux daemon start\|status\|stop\|restart\|logs` | Daemon management: `start` only when none runs; `restart` in place (an older daemon is stopped after asking); `stop` ends every session (not revived) |
| `rakumux session list\|get\|read\|wait\|report` | JSON commands for agents and scripts |
| `rakumux session hook --agent A [--event NAME]` / `hook-config --agent A [--install]` | An agent's hook (JSON on stdin, always exit 0 and `{}`, Droid's `{"suppressOutput":true}`; `--event` for input that doesn't name its event) / print its hook configuration, or write it as a file of Rakumux's own the agent loads (`--install`: GitHub Copilot's `~/.copilot/hooks/rakumux.json`, Grok Build's `~/.grok/hooks/rakumux.json`, Antigravity CLI's plugin `~/.gemini/config/plugins/rakumux/` with its `plugin.json`; refused for agents whose hooks are merged into their settings) (`integrations/README.md`) |
| `rakumux account login \| logout \| status [--json]` | The Rakumux account for AI session titles and the agent feed (also Settings → Account): `login` prints a link, a code and (on a terminal) a QR code and waits for approval in any browser; `logout` also revokes the sign-in at Clerk (it says when it couldn't); `status` shows who is signed in and each live session's AI description (`--json` still carries `ai_session_titles`, `ai_session_summaries` and `feed` for scripts) |
| `rakumux devices pair \| ls [--json] \| rm DEVICE \| log [--json]` | Devices that sign what rakumux.com asks of this machine (also Settings → Paired devices; `D` in the TUI pairs at once): `pair` shows a one-time code, the signer site's link and its QR code, then asks to pair the device sent with it, by name and fingerprint; only what a paired device signed is carried out (until one is, nothing); `rm` forgets one (by name or key id); `log` shows what became of each signed command: the device that signed it, or why it was refused |
| `rakumux remote on [--port N] \| off \| pair \| status [--json] \| token [--rotate]` | Remote access for the phone app over Tailscale (the TUI offers it once): `on` saves it in `remote.json` (stays on), restarts the API and prints the URLs, the token, an `rakumux://connect` link and (on a terminal) its QR code; `pair` shows them again; `off` turns it off; `token --rotate` makes a new token (re-pair the app) |
| `rakumux machine add NAME URL --token T \| ls [--json] \| rm NAME` | Other machines whose sessions are listed and used here (their `rakumux-api` URL and remote token) |
| `rakumux sprite connect [--token T] [--sprite NAME] \| status \| disconnect` | Your own Fly.io Sprite for sessions (signed in, its replies in your feed and yours typed into its agents); `rakumux new --sprite` (or `--machine NAME`) runs a session there; `disconnect` revokes its feed credential; `--replies`/`--no-replies` of 0.1.32 and earlier are accepted and ignored |
| `rakumux-api [--port N] [--detach] [--remote-listen ADDR:PORT]...` | External HTTP API on 127.0.0.1, plus the remote listener when remote access is on (`api/README.md`) |
| `rakumux-mcp` | MCP server for agents, e.g. `claude mcp add --scope user rakumux -- rakumux-mcp` (`mcp/README.md`) |

TUI keys come in two modes. **Session mode**: everything goes to the program except `Ctrl-\`,
which switches to **Rakumux mode** (and `Option`/`Alt`+`↑/↓` when `cycle_keys_in_session` is
on). Rakumux mode (also where the TUI starts): `↑/↓`, `j/k`, `Option`/`Alt`+`↑/↓` select (the
session preview fades by 30% in Rakumux mode and 45% under a dialog or for saved output,
while the list never fades; the tabs, a header and + New session keep the last session in view,
one the filters show), `←`/`→` switch between the tabs, Workspaces, Status and Agent,
wherever the selection is (`h`/`l` on the tabs row), `f` the Inbox and `B` Heartbeats, the left column's tabs (again: back to the sessions), and `t` rtop, the
drawer (shows it with the keys, gives it the keys, hides it; below),
`gg`/`G`, `Ctrl-d`/`Ctrl-u`, `{`/`}` (previous/next folder, app or status) (a Ctrl or Alt
that no shortcut uses is ignored, so Ctrl-↑ from a phone's key bar moves and Alt-q quits), `Enter`/`i`/`l` go in (revive/restart; on a
folder header, a new session there), `Esc` (after cancelling a pending key or the filter) or
`Ctrl-\` back to the session you came from (with none, as after a start or a UI reload, into the
running session in view), `Tab` last session, `1`-`9` go into that session,
`n` new, `N` new sessions in this folder on your Sprite or here (the `☁ Sprite` toggle), `r` rename, `s` a new AI title for the session, `e` where the session has worked (`E`
every session's), `y` copy a place's path (below), `p` pin, `w` workspaces (below: switch, add, rename, delete), `W` move the session to another workspace, `J`/`K` move the session down/up, `x` close, `d`/`dd` delete (`H` the session history), `D` pair a browser or phone (`rakumux devices pair`), `z` full
screen, `b` hide Master detail's list beside the session and show it again (below), `T` the
terminal panel where it was last placed, `|` it beside the session, `-` below (below), `P` the Folders modal (Enter on the tabs: the active tab's), `/` filter, `Ctrl-y`/`Ctrl-e`/
PgUp/PgDn scroll the preview, `\` send `Ctrl-\` to the session, `t` rtop (below), `?` Help, `,`/`o` Settings, `a` sign in (signed in: the account dialog; in the sign-in dialog `c` copies the link to the clipboard over OSC 52), `U` Update, `R`
ask to restart only this UI (`y`/Enter confirms, `n`/Esc cancels; reload the launcher and latest
build; daemon and sessions stay up), `S` ask to restart the server and its services (the server in
place with this build when it can: `y`/Enter, sessions keep running; otherwise `y` only, since that
ends them; once it answers, the account service and the local API too, each when it runs, on this
build: `AccountAccess::restart` asks the service to stop and starts this binary's, `remote_access::
restart_api` SIGTERMs `rakumux-api` and runs `--detach`; also Settings → Restart server, which shows
the running server's version), `q`
quit. There is no header: the panes start at the top row, and the list's first row (Sidebar) is
its tabs, `◔ Status ▾  ▤ Repos    ◇ Agent` (Status is active at every start; every
tab keeps room for the active one's `▾`, so switching tabs moves nothing): the
active one is bold, underlined and names its filter (`▤ web ▾`, `◇ claude ▾`,
`◔ 2 statuses ▾`); short
rows narrow the gaps, then drop the `▾` and its room from every tab
(`⊞ Workspaces ◔ Status ◇ Agent`: names from 28 columns of list, the `▾` from 34), then show the
inactive tabs as their marks. The tab bar (Tabs) shows the active tab's mark
and filter at the left (`◔ Status ▾`); only Master detail shows the three tabs.
The session tab bar (Tabs, and a session under tabs on a phone) holds the sessions
the active tab's filters show, in the folders' order (folder by folder in the order the
user set) whatever the active tab
(`SessionList::tab_order`, `ShownAs::Tabs`), so a tab keeps its place and number while its
session works or is read; stepping
(cycle keys, `↑`/`↓`, `1`-`9`), clicks, drags and `J`/`K` there follow that order (`App::shown_as`).
Tabs that don't fit scroll to keep the selected one in view, holding still while it moves among
those shown (`layout::render_tabs_from`, `App::tab_first`), and the ends say how many are hidden
(`‹3`, `5›`; a click goes to the nearest one).
**The left column** (`app/left.rs`, `components/left.rs`) has three tabs fixed at its top as its
header, a level above the list tabs (`layout::left_split`: a band of `left_tabs_rows`, 3 rows or 1 on short
columns, on `Palette::surface`): `▾ Launch (w)   ≡ Inbox ●N (f)   ♥  Heartbeats (B)` (the first is the workspace shown; each
says the key that shows it, `w` showing the sessions and the menu of workspaces; `♥` has two
columns after it, as many fonts draw it wider; the active one bold and underlined, in the accent
while the column has the keys; short rows narrow the gaps, then drop the keys, then the marks, then the count),
each a click target (`Hit::LeftTab`; on the active one, what's read whole goes back to its list)
and, beside the session, `«` at their right, which hides the column. Workspaces is the
sessions of the workspace shown, with its grouping sub-tabs on `Palette::panel` directly beneath the header, and its tab names that
workspace and opens the menu of them (below); the Inbox (`f`, or Settings; `app/feed/pane.rs`) and Heartbeats (`B`, or Settings;
below) show directly below the top tab bar (`layout::left_panel_body`; the Inbox's cards a blank row under its full header), with `‹`
on the active Inbox or Heartbeats tab while one thing is read whole, clicking it going back (`Hit::FeedBack`,
`Hit::BeatBack`). What the tab shows has Rakumux mode's keys
(`App::keys_panel`, `drawer::Panel`; `App::panel_key`) unless the drawer has them; `f` (`B`) again,
or `Esc` (after a pending key and from a reply or heartbeat read whole), goes back to the sessions
(`App::show_sessions_tab`, as picking a grouping, a folder or a workspace does). Session mode leaves
the tab as it is: going into a session from the Inbox, the Inbox is there when Rakumux mode comes
back. With the column hidden `f` and `B` show it, and the keys move the sessions otherwise. The tab
is this window's, never saved: every start shows Workspaces. Only what's on screen works: the feed
and the heartbeats are read every 2 s while theirs shows. On a phone each fills the screen under the
tabs, and on a stacked window the Inbox and Heartbeats do (`PaneSizes::left_panel`). Tabs has no column:
the Inbox or Heartbeats takes the session's place under the tab bar in Rakumux mode (`Screen::panel`),
under the same three header tabs, with a tab of its own in the bar (` ≡ Inbox ●N `, `Hit::PanelTab`); the
Inbox has the selected reply beside its cards there from 100 columns (`layout::feed_tab_columns`).
**The drawer** (`app/drawer.rs`, `components/drawer.rs`) is rtop (`t`, or Settings; below), under a
band naming it (`▥ rtop`, in the accent while it has the keys). It is hidden at every start and
never opens by itself; the shown/hidden state is this window's, never saved, and rtop samples only
while it's on screen. Master
detail docks it on the right (`layout::split_with`, `Screen::feed`): left column | session | a
one-column line (`Screen::feed_divider`, dragged to resize, saved as
`sessions.feed_width`) | the drawer, `layout::default_feed_width` (44 columns, a quarter of wide
screens, at most 60) and at least `FEED_MIN_COLS` (30). The session narrows and takes the new
size at once, as a dragged divider gives it (`sync_terminal_size`); it docks only while the session
keeps `FEED_SESSION_MIN_COLS` (60) beside it (and Master detail its list or rail: hiding the list
makes room). Narrower windows from 80 columns show the drawer in the session's place in Rakumux
mode only (beside or under the list) and session
mode keeps the session's full width. Tabs gives it a tab of its own in the tab bar (` ▥ rtop `,
after the Inbox's or Heartbeats', before a `│`, unnumbered, never moved); selected, it fills the body
under the bar. On a phone it fills the
screen while it has the keys (`App::rtop_has_keys`): `t` shows it with them, gives them to it while
the left column has them, and hides it while it has them; a click gives them to the side it lands
on; `Esc` gives them back, hiding it where it would leave the screen (a phone); session mode gives
them back too. The footer names the selected
card's session (rtop's selected row's) while a panel has the keys. On the Inbox, the selected card is drawn
heavy all round (`┏━┓┃┗┛`, the others rounded; same rows, so nothing shifts), in the accent and bold
while it has the keys, grey otherwise. With them `↑`/`↓`/`j`/`k` go through the cards, `Enter` (or a second click,
a tap on a phone) reads the selected reply whole in the cards' place (the band's `‹`, or `Esc`,
goes back; `↑`/`↓` scroll it; `Ctrl-d`/`Ctrl-u`, PgUp/PgDn page it), and `Enter` there (or beside
the cards) goes into its session when it runs here; `Space` (or a click on a card's `▾ more`)
shows the selected card whole in the list (`▴ less`, or `Space` again, back; `FeedStore::expanded`,
this window's); `←`/`→` and the keys that act on the list's
session do nothing. It lists the account's machines' turns, newest first, under a header per time
period, the ones ready's sessions have (`ReadPeriod`: `◷ last hour`, last 2, 4, 8, 12 and 24 hours,
older; a bar with how many, the first card shown always under its own), each a card
(`components/feed.rs`, `app::feed::Card`), a row apart and as tall as what it shows: on its top
border when (`card_stamp`: within a day `14:32 · 3m`, older `Nov 22 14:32`; narrow cards the time or
date alone), then the
workspace its session is in (this machine's sessions, whichever workspace is shown: entries carry
none), in its own colour (`App::workspace_colors`), `›` and the session's name, then quieter its
agent, folder, repository (only for this machine's sessions
listed here, from their git context, and not when named like the folder: entries carry none) and
`⎇ branch`, and at the right its status
(`done`, `sending`, `working`, or the newest reply written back to it: `reply waiting`, `reply
typed in`, `answered`, `reply not sent`; only the mark when short of room); inside, the
prompt on a bar (its first line), then the answer's first 10 lines (`ANSWER_LINES`), its Markdown
drawn in the text's own colour, not muted (`▾ more` on its bottom
border when there's more; expanded, all of it, at most the feed's height)
(`components/markdown.rs`, pulldown-cmark); a prompt still waiting shows a spinner and `agent is
working on a reply` there, with under it the subagents its turn started, a line each (a spinner
while it runs, `✓` done, `✕` failed, `·` gone quiet; its label and how long it has taken). With
the Unread deck empty, `You're all caught up.` offers `Back to Status (⏎)` (Enter or a click: the
list's Status tab, `Hit::FeedBackToStatus`) beside `View read (N)`. Only the cards around the selected one are measured each frame; while
they don't all fit, a scrollbar in the column right of them (a `▐` thumb, the accent's while the
Inbox has the keys; `scroll_thumb`) says where the cards shown sit among them all, by their places in
the list, at the top only when the first shows and at the bottom only when the last does. A reply
read whole longer than its pane has one beside its body too. A prompt
still waiting for its answer (rakumux.com's `open` turns, from the uploaded chats) is a card of
its own, `working`, until the entry that answers it takes the card over. A reply read whole is
its turn, its Markdown drawn, then its thread when someone wrote back; `r` (or a click on its
`↩ Reply` button) writes back to it, on a session's newest card only (`FeedStore::reply_to`), as
rakumux.com requires (an entry answering a reply is marked `↳`); on a `working` card, to the
session's newest entry when that's in the prompt's chat, else to the session itself (a session
message). The footer,
always one row at the bottom (in zoom too), is a full-width bar: orange with dark text in Rakumux mode, muted blue (Tokyo Night's `bg_visual`)
while a program takes the keys. At the left `session: ● <name>` with the status mark its list
row has (in Rakumux mode the selected session, else the one kept in view, or the selected card's
while the feed has the keys; the one taking the keys in session mode; none for the terminal
panel), since the detail has no title row: the session's terminal fills it from its top row;
then messages and the daemon connection while it isn't up (`⠋ connecting`, `✕ daemon
unavailable`). In the centre the label, the name of the workspace shown (`Launch`, `All workspaces` (`All` short of room), `No
workspace`; quiet on the blue bar; a long one cut to a quarter of the row; `TERMINAL MODE` while the
terminal panel has the keys; the bar's colour says the mode), centred while it clears both sides, else between them. On the right buttons
(a darker shade of the orange bar; dark chips on the blue one): in Rakumux mode, while the left
column isn't on screen (hidden, or the Tabs layout), `f ≡ Inbox` (it does what `f` does; with
`●N`, as the column's Inbox tab: `●99+` beyond 99, the feed entries that finished during this run and
arrived since the feed was last on screen: memory only, `FeedStore::unseen`, counted while the
account's feed is on), `? Help` and `, Settings`, then the
Rakumux account: `a Sign in` while signed out (a tap asks for a sign-in code
at once), `a ✓ Signed in` while signed in (a tap opens the account dialog), then two links
without keys, coloured apart from the buttons (`components/footer.rs::link_style`): `Upgrade plan`
(the accent) and `GitHub` (a dark chip), each a dialog (`AppMode::Link`, `app/links.rs`): Upgrade to
Pro, what Pro adds and `https://rakumux.com/plan`, or the repository's URL; `c` copies it over OSC 52
(a terminal can't open a browser for us); `Ctrl-\` alone in session mode; and last, quieter, this Rakumux's version (`v0.1.37`, a
local build's `v0.1.0`). In Rakumux mode, just left of the buttons, a **tip** (`app/tips.rs`, `App::tip`): a key and what it does (`T terminal
panel`, `f every agent's replies`, `t rtop: what sessions use`, the Rakumux key's `session or
Rakumux mode`, `U update (sessions stay up)`, `e where it changed files`, `v Master detail or
Tabs`, `p pin to the top`, `Tab last session`, `a answer agents from the web` only while signed
out, `drag copies a session's text`, `D pair a browser to write back`, `B heartbeats: tasks on a clock`), its keys bold as a
button's, its text in the version's ink. The local date picks it, so it's the same all day and the
next day shows the next one; a click or tap on it (`Hit::FooterTip`) shows the next one (this
window's, memory only), never runs it. None in session mode (those keys aren't Rakumux's there),
while typing a filter or under a dialog, nor with `sessions.tips` off (Settings → Tips in the
footer). To count while the feed is hidden the TUI asks the account service for
it every 10 s as a `background` read (every 2 s while it shows). The tip and the version may take
the label off centre, as the buttons may, but never cut the session or the message or drop a
button (and the tip moves none): each shows only while it fits whole, a column or two clear around
it. When the row is
short the tip goes first (it shows only while the version does), then the version, then the session gives way (to its name alone, then nothing), then the message is cut, then
buttons go from the right (the links, the account, Settings, Help, then the Inbox's, which carries the
count); the label never goes, a long name cut.
Help and Settings list every key; Settings runs them. A welcome tour
(`components/welcome.rs`, `AppMode::Welcome`) opens on startup until its "Don't show this on
startup" box (on every card, Space) is ticked; `t` in Help replays it. Drag the divider to resize the
list, and the line left of the drawer to resize it.
Beside the session (Master detail, 100 columns or more) the left column's tabs end with `«`
(`Hit::HideList`): it, `b` or Settings hides the column (`App::toggle_list`, `PaneSizes::list_hidden`)
and the session takes its columns, leaving a `layout::RAIL_COLS` (2) wide rail at the left edge, a
sliver of the column with `»` at its top and the divider's line (`Hit::ShowList`: a click
shows the list again, as `b` does). Keys still move through the sessions while it's hidden. The session on screen takes the new pane size at once (`sync_terminal_size`, as a dragged
divider does). Stacked and phone screens and Tabs show no button and ignore it (`b` says so);
the state is this window's, never saved, and comes back when the window widens again.
Once a phone app that connects over Tailscale is out (`remote_access::PHONE_APP_RELEASED`, false:
the native app goes through rakumux.com), when Tailscale runs on the machine and phone access was
never set up (no `remote.json`), Rakumux asks once, in Rakumux mode with no other dialog open (so after the tour), "Use Rakumux from your
phone?" (`AppMode::PhoneOffer`; `sessions.phone_offer_seen`): `y` turns it on and opens the pairing
dialog (`AppMode::Pairing`: the QR code of the `rakumux://connect` link, the URL and the token;
`x` turns phone access off), `n` leaves it off. After that, `rakumux remote on|off|pair`
changes it; Settings has no phone or AI naming rows (API keys come from `config.json` or
`ANTHROPIC_API_KEY`/`OPENAI_API_KEY`).

Phones (under `layout::PHONE_BELOW` = 80 columns; phone terminals
are about 40–60 columns in portrait): Master detail shows one thing at a time: Rakumux mode is
the session list alone, full screen (the feed, while it has the keys); a tap on a session (or
`Enter`) goes into it, and session mode
gives it the screen under a row of tabs, one per session (no folder filter; a tap on
a tab switches session and stays in session mode). Tabs keeps that row of tabs over the selected
session in Rakumux mode too. `Ctrl-\` (or a tap on the footer's label) goes back to Rakumux mode.
Moving through Master detail's list on a phone doesn't resize anything: no session is on screen
there.

Narrow windows (Sidebar from 80 to `layout::SINGLE_PANE_BELOW` = 100 columns): in Rakumux mode
the list is stacked on top, a one-row divider under it, and the selected session's detail (its
faded preview) below, so switching sessions shows them. The list gets 40% of the rows above
the footer, at least `LIST_MIN_ROWS` (10: the tabs, a folder's header and two sessions) and leaving the detail
`PREVIEW_MIN_ROWS` (4); dragging the divider sets that share (`sessions.stacked_list_percent`).
Below `STACK_MIN_ROWS` (15 rows above the footer, a 16-row screen) Rakumux mode shows the list
alone. Session mode fills everything above the footer. Taps arrive as clicks, so the footer is a
tap target too (`Hit::ModeBadge`, `Hit::FooterKey`, recorded by `components/footer.rs`): in a
session the label and the `Ctrl-\` button switch to Rakumux mode like `Ctrl-\`, in Rakumux mode the
label does what `Esc` does (back to the session you came from; while a panel has the keys, its
`Esc`), and `? Help` and
`, Settings` open them. Dialogs are at least
min(screen width − 2, 48) columns (`components/utils.rs::popup_width`), wrap their key lines and
grow to fit their text; the welcome tour tightens its spacing when it doesn't fit, and Settings
puts values under their labels when both don't fit.

**Terminal size across windows.** A session is one terminal with one size, so every window shows
the program drawn for that size. The size follows the window being used (like tmux's `window-size
latest`): each window's own layout comes from its own width, and when its user does something (a
key, a click or a tap, the window coming to the front: focus reporting, `EnableFocusChange`), the
session it shows takes that window's session-mode pane size (`App::claim_terminal_size`: `Resize`
as controller, `Fit` as observer). The daemon ignores an observer's `Fit` only while the controller
typed in the last 5 s (`CONTROLLER_TYPING`), so whoever is typing keeps their size. Nobody fits
back by itself, so two windows never resize a session back and forth.

The list (`app/session_list.rs`) holds every folder's sessions. Under the Workspaces tab
(`Grouping::Workspace`) each workspace shown has a section bar (its name in its workspace color,
live/total; selectable), with unassigned sessions under `No workspace` last (`grouping::WorkspaceKey`:
sorted alphabetically ignoring case). The Workspaces tab's filter is the section picker modal: only
the chosen workspaces' sessions (while `P` still opens the folder filter modal). The list never
reorders by itself: activity doesn't move a session or a group. Sessions follow the order the
user set, and sessions without a place go last, oldest first, so a new session appears just
above "+ New session". **Section bars** (`components/session_list.rs::section_header_line`): a
section's header (a repository's, an agent's, a status's; ready's read periods stay plain
sub-headers) is a bar across the list on `Palette::surface` (`Palette::selection` while
selected): its mark (a status's), its name in bold, then at the right its count and `▾`, or
`▸` while collapsed. A click or tap on a bar (`Hit::ListRow` on a `ListRow::SectionHeader`), or
Space on a selected one, collapses its sessions under it, or opens them again
(`SessionList::toggle_collapsed`; per window, never saved): a selected session it hides gives
the selection to the bar; selecting one of its sessions otherwise (its tab, the feed, a new
one) opens it; a text filter shows every section open. Enter on a bar still opens the tab's
modal.
Headers' names (a repository's, an agent's, a status's) and their rows' text start in one
column; the two left of it are the gutter, where a status's mark sits and
a row's marks go: its pin, the places' `▸`/`▾`, the copy mark, and
`+ New session`'s `+`. With AI session titles on, a live session's name (its title) keeps two
columns after it: a spinner while a new title is being made, else the ↻ under the pointer
(`Hit::TitleRefresh`), which makes one; the row has no line for a description or the user's last
message. Ready's read-period headers (mark and words) and their rows (text, gutter and places) start one
column further in than ready's header and a row directly under any header (`READ_NEST`). A
dragged row's bar is just left of its gutter.
**Pinned sessions** always appear at the top of every tab (Workspaces, Status, and Agent) in a
collapsible `Pin` section (`Section::Pin`, `★ Pin`), in one order of their own
(`SessionList::pinned`, `sessions.section_order` under `pinned`: the order the user gave them,
then the rest folder by folder), and are not repeated in their workspace, status, or agent section
below (empty regular sections are dropped). `J`/`K` or a drag reorder pinned sessions within `Pin`
across all tabs (even when `ready`). In the list a pinned session shows the gold `★` in its gutter
just left of its name, always;
the tab bar shows ★ after their name (`layout::PIN_MARK`). In terminals that report
pointer movement (desktop terminals, also over SSH; not phones), the session row under the
pointer shows its pin toggle there: `☆` to pin it, the gold `★` to unpin it; a click on it (`Hit::PinToggle`, only under the
pointer, so a phone's tap on a pinned row's `★` opens the session) does that without
selecting the row, and `p` still pins the selected one. Dragging a session row (Sidebar) or tab (Tabs) moves it live (a blue bar marks the row while
held); `J`/`K` move it one place. Moves stay in the session's part of the list: its section
(`sessions.section_order`: `repo:<name>` under Repos), its folder in the session tab bar
(`sessions.session_order`). A click
without movement still just selects.
The first load still selects the most recently used session.

Under Repos and Agent, each section's sessions are sorted by status (`StatusGroup`'s order), with a
selectable sub-header before each status (`ListRow::StatusHeader`, a lone one too; Enter opens that
tab's modal), and `J`/`K` or a drag keep a session inside its status.

The Agent and Status tabs group the same list differently (`app/grouping.rs`). Agent
(`Grouping::App`): a bar per agent or app (`AppKey::of`: the session's `agent.kind`, else its foreground program unless a shell, else
`launch.argv[0]` unless a shell, else `shell`; an ended session keeps its agent), agents first,
then other programs, then `shell`, each by name, with live/total. Status: a header per status
(`StatusGroup::of`, like the rows' status marks: waiting for you (`?`, orange: a question, a permission prompt
or a menu; `·` is an unknown status), unread (a finished turn not yet
looked at), working, waiting for response (the `WaitingForResponse` activity phase), running
(live, nothing reported), exited, dead, then ready (idle: a reply that's been read)), in that order, with a session count. Each app and status has an order of its
own (`sessions.section_order`, by `Section::key`: `app:claude`, `status:working`): the order the
user gave them there, then the rest folder by folder (launch folder first), pinned sessions
among them. Dragging and `J`/`K` reorder a session within its header across folders, never into
another header, and never change the folders' order. Ready is the exception
(`StatusGroup::by_last_read`): its sessions are listed by when each was last read
(`last_active_at`, which going in sets, as it turns an unread reply ready), most recent first,
under a sub-header per period (`grouping::ReadPeriod`, `ListRow::ReadPeriodHeader`: `◷ last hour`,
last 2, 4, 8, 12 and 24 hours, older; each holds those read since the one before), the clock from `Icons::clock`, tinted like its sessions' marks; with a session
count; selectable, Enter opens the Status modal on ready; it and its rows a column in from
ready's), so reading one moves it to the top (pinned sessions stay in `Pin` at the top).
The periods are measured from
the list's clock (`SessionList::set_clock`, every tick), so sessions move down them as time
passes. Nothing there can be moved (`J`/`K` say so). Sub-group headers, ready's periods and the statuses inside a repository or an app (below), are a bar quieter than a section's (`components/session_list.rs::subgroup_bar_line`, `Palette::subgroup_bar`, no fill in 256 or 16 colours). A ready session's mark (`○`, wherever it's
shown) is amber like an unread reply's `●` but quieter (`format::read_period_style`: the amber
faded 30% when read within the hour, 50% within the day, then muted), and ready's header has the
last hour's. A session row is its name, then one line under it, `▸` in the gutter left of it
(`components/session_list.rs::place_content`, `app/places.rs`): under the Workspaces tab, whose
bars name the workspace, its status (`StatusGroup::label`, in its mark's colour; an ended
session's `exited · ⏎ restart` or `dead · ⏎ revive`), under every other tab the workspace it's
in (in its workspace colour, else `No workspace`), cut where the age and mark above end. No line
names its agent or app (the Agent tab groups by it). `e`, `E` or a click or tap on
the `▸` or that line (`Hit::PlacesToggle`) opens its places under it (`▾`; closed by default, per
window, not saved): each place a pair of lines two columns further in, a muted rule (`─`) above
each: first where it works now (`PlaceRef::Current`: its git context's working tree, else its
cwd), then every other (`app::places::listed_places`), most recent first: its path (in the
session's folder, the folder's name, or `~/…`), then its repository's name (`format::repo_label`:
not when its folder has that name) and branch, and its age at the right (where it works now: its
place's, when it changed files there). No place has a mark or bar left of it. The list is the daemon's places, so a checkout the session only started in or read
from isn't among them. Paths are cut at their start when narrow, the same on phones. `↓`/`↑`
(`j`/`k`) step through the selected session's open places pair by pair as if each were a row
under it, where it works now first (`App::step`; `SessionList::selected_place`, dropped by any
other selection), and `y` copies the path of the one they're on, else of the folder the session
works in now, over OSC 52 (`App::copy_place`). The place under the pointer (on either of its
lines), and the one the keys are on, shows `⧉` in its gutter and its path brighter (bold for the
keys). A click or tap on either of their lines copies its path (`Hit::Place`) without selecting
the row. A session taller than the list (its places open) shows the part around the
place the keys are on. A status
change moves a session to another header, but the selected session stays shown when it stops
matching the filter (an answered question), until something else is selected. Their modals
(`AppMode::Sections`, `components/section_picker.rs`) work like the Folders modal: All, then each
agent or status with counts (Status lists every status); typing narrows, `Tab` (and `Space` while
nothing is typed) tick several, `Enter` shows them, `Esc` closes. A click on a tab activates it,
on the active one opens its modal (the Repos tab's: the Folders modal); `P` opens the Folders
modal from any tab and a folder picked there makes the Repos tab active. New sessions still go
in `App::current_folder` (a selected repository's bar: the folder of its first session); a
folder filter only counts while the Repos tab is active.

New session (`n`, "+ New session", Enter on a folder header) creates immediately with the generated name
(`New session`, `New session 2`, … within its folder, until its AI title or the user names it),
selects the new session and enters session mode at its login-shell prompt, without a naming modal.
A single click on "+ New session" creates and enters it on desktop and phones; it never just selects
the action row. The
session goes in the current folder (`App::current_folder`: the selected session's or header's
folder, retained on the folder filter and "+ New session" rows; a single-folder filter takes
precedence; without folder context, the launch folder). A session made in a folder the filter
hides adds that folder to the filter. Other folders, commands and startup commands are CLI-only:
`rakumux new --cwd DIR --cmd C -- ARGV`.

**Layouts.** Settings → Layout or `v` in Rakumux mode switches between Master detail and
Tabs.

**Workspaces.** With a daemon that has `workspaces`, the left column's Workspaces tab names the one
shown after a chevron, and nothing else (`▾ Launch`, `▴` while its menu is open; cut short of room; `All` for All workspaces): All workspaces (every session), a workspace, or No workspace (the sessions in
none). A click on it (`App::click_left_tab`, `click_workspaces_tab`) switches to the sessions tab when coming from Catchup or Heartbeats without opening the menu, and when already on Workspaces opens the workspaces menu as a popover right under it (`components/workspaces.rs`, `popover`): a
row each with its sessions' count, the one shown ticked; Enter or a click switches the sessions
listed, a click off it or Esc closes it. The Inbox and Heartbeats go across workspaces. The Tabs layout
has no column: there `⊞` (the menu, as a modal) and a button per view (`Hit::WorkspaceTab`) are in
the footer's left, in the session's place
(`components/footer.rs::fit_tabs`, `tab_styles`, after a light `workspaces` label while everything
fits beside it, `label_tabs`); short of room the one shown stays with as many others, in order, as
fit beside `+N`, which opens the menu. `w` or Settings → Workspace
(`app/workspaces.rs`, `components/workspaces.rs`) opens the workspaces modal: All workspaces, each
workspace, No workspace, each with its count, the one shown marked `✓`, then `+ Add new
workspace`, which turns into a field for the new name (Enter makes it and shows it). Enter or a
click shows the row under the cursor; `e` renames the workspace under it in place, `d` twice
deletes it (its sessions are then in none); the key line's `e rename` and `d delete` take a
click. The list (`SessionList::set_workspace_view`, `WorkspaceView`) holds only the view's
sessions, every tab and the session tab bar with them; the others wait aside
(`every_session`), so a session another client moves elsewhere leaves the list as it would on
deletion. The view is saved (`sessions.workspace`: absent for All, where a first start begins,
`unassigned`, or a workspace's id), and a saved workspace that's gone shows All. New sessions
(`n`, a heartbeat's `Ask agent`) start in the workspace shown (in none under All and No workspace). `W` (Settings →
Move to workspace) opens the same modal for the selected session, without All (`Move <name>
to`, `+ New workspace`): Enter moves it (`session_workspace`). Going into a session another view
hides (the feed, a restore) shows All. A daemon without `workspaces` gets "restart it (S)", and
its footer still names the session.

**rtop.** `t` in Rakumux mode or Settings → rtop (`app/rtop.rs`, `components/rtop.rs`) shows, in
the drawer (above), what this machine and Rakumux use over time, drawn as btop does,
read with `SessionApi::resources` off the UI thread about every second while it's on
screen (the first two samples half a second apart). Each sample's use is kept in this window's
memory only (`app/rtop/history.rs`): a point a sample, the last 300 (about five minutes), for the
machine, Rakumux's total and each row (at most 512 rows' series, processes last), a row's dropped
when it's gone; off screen the samples are forgotten and the history kept with a gap, its sort,
folds and selection too. First the machine's `cpu` (of every CPU together), `mem` (used of total)
and `net` panels (`components/rtop/graph.rs`: braille graphs, the newest at the right, coloured
by level, green, orange from half, pink from four fifths; Rakumux's own share in the accent under
the machine's; download up, upload down; the current values in their borders), side by side from
90 columns, else cpu over mem and net; short drawers give them a line each, then a line of
numbers. Then rows: this window, the server (`rakumux-ptyd`), the other windows, then the other
clients (`rakumux-api`, the account service, CLI calls), a blank line, and each session (name,
app and folder) with its processes as a tree under it when it runs more than one (each with its
arguments, quieter), and their `Total` under them. Columns: a graph of the sorted column (CPU,
by name too, and network each on its own scale; memory on one scale for every row; a known zero
is a baseline dot, unknown nothing), pid, CPU (a percentage of one CPU, as `top`; orange from
50%, pink from 100%), resident memory, and bytes received and sent a second over its TCP
connections (`—` where unknown); narrower, the graphs go, then the pid, then received and sent
merge, then network goes. Rates are the last two samples' differences (a pid whose name changed
gets none). The column the sessions are sorted by has a `▾`. Under the rows, while the height
allows, the selected row's panel: its `cpu`, `mem` and `net` over time (it goes first when
short). With the drawer's keys, `↑`/`↓` (`j`/`k`, the
cycle keys), PgUp/PgDn, `Ctrl-d`/`Ctrl-u` and Home/End (`gg`/`G`) select (the selected row is
highlighted, and a click selects one: again, or a tap on a phone, goes in; the wheel moves);
`←`/`→` (`h`/`l`) and Space fold and unfold a session's processes; `s` sorts sessions by memory
(the default), CPU, network or name; Enter goes into the selected row's session; Esc gives the
list the keys; `t` hides the drawer. A daemon without `resources` gets "restart it (S)".

**Heartbeats** (Beats in code). `B` in Rakumux mode or Settings → Heartbeats (`app/heartbeats.rs`,
`components/heartbeats.rs`) shows the left column's Heartbeats tab: the heartbeats of every folder, read
with `SessionApi::heartbeats` off the UI thread every 2 s while the tab is on screen (the daemon
sends no heartbeat events), two lines each: a mark (`◌` its agent is setting it up, purple; `●`
on; `○` paused or empty), the name and when it runs next (`in 25m`, `setting up`, `paused`,
`empty`), then its schedule, folder and last run; by folder and name. Under the selected one its
buttons (`BeatAction`: `r run`, `p pause` or `e enable`,
`c edit`, `d delete`; short of room edit and delete stay), each a click target, and under
them all `+ New heartbeat`, a row to select like them (`BeatsView::on_new`; the only one when
there are none). `↑`/`↓` (`j`/`k`) select; `Enter` shows one whole (its
buttons, how it runs, its command and prompt in full (wrapped here, `wrap_spans`; taller than its
room it scrolls, a scrollbar beside it: `PgUp`/`PgDn`, which otherwise scroll the run's output,
and the wheel over it; `BeatsView::text_top`), then every run the daemon recorded,
newest first (`heartbeat_runs`, read with the heartbeats; more as the selection nears the last
read): its number, what became of it (`working`, `done`, `ended`, `deleted`, `skipped: …`,
`failed: …`) and when; the newest is selected and stays so as runs come, another stays selected
by its `seq`. In Rakumux mode the session pane shows the selected run (`App::run_peek`, which
`shown_session` and `reconcile_detail` follow while Heartbeats shows one whole): its terminal,
live while it runs, its final screen once it ended, a deleted run's saved output
(`session_history_read`), or why there's none (`DetailView::Note`). `↑`/`↓` pick a run,
`Enter` goes into it (a deleted one is restored first)); `e` from the list shows it whole first, and there enables
it (a paused one: an agent's heartbeats turn on by themselves); `p`
pauses; `r` runs it now; `c` edits it (the form below on it, `HeartbeatForm::edit`, the keys in its name:
`Save` sends `heartbeat_update` only what was changed there, so an untouched command of any shape
(`FOO=1 ~/bin/claude --x`, `cd web && claude`) or a newer schedule stays; it runs on, or stays
paused, as before; its folder can't change); `d` twice (or two clicks) deletes it (its runs stay). `n`, `Enter` on
`+ New heartbeat` or one click on it opens the **New heartbeat form** (`AppMode::NewHeartbeat`,
`app/heartbeat_form.rs`, `components/heartbeat_form.rs`): Name (the generated one when empty),
Runs (`Every` an interval, 1h; `Daily` at a time; `Days`, Monday to Friday until ticked
otherwise, at a time), Folder (the current one; any the daemon knows), then the command each run
is: Agent (those used most recently first, in the folder, then anywhere), Arguments (each agent's
own, kept while another is chosen; at first those with which it doesn't stop to ask,
`AgentCommand::unattended`: `claude --dangerously-skip-permissions`) and Prompt (several lines:
`Alt-Enter` or `Ctrl-J` starts one, a paste keeps its own; as many rows as its text takes, 8 at
least, while the screen has them, then it scrolls with its cursor: `↑`/`↓`, `PgUp`/`PgDn` a page,
`Home`/`End` its start and end, and the wheel over it, which leaves the cursor until a key
(`PromptView`, kept by the drawing); a scrollbar down its last column, `components/scrollbar.rs`,
Help's); under them the command as it will run,
while there's room. On the agent or its arguments a list over the rows under them says what that
agent takes (`app/argument_suggest.rs`): typing narrows it, or lists the values of the argument
before the cursor; a half-typed word's best is picked, `↑`/`↓` pick another, `Tab`, `Enter` or a
click takes it, `Esc` leaves what's typed. `Tab`, `Enter` and `↑`/`↓` go through them, `←`/`→` choose, `Space` ticks a day, `Esc`
closes (a click off it doesn't, so nothing written is lost), `Ctrl-S` creates (or saves) from any field. `Create` needs the prompt and a
schedule, and arguments a shell reads as one command's (`commands::problem`), makes it enabled (the user wrote it) and shows it whole; what's wrong, the daemon's
refusal too, is said in the form. `Ask agent` makes it for its agent (`by_agent`), paused while
the agent sets it up (`awaiting_approval`), with the prompt and schedule when a prompt was
written; the agent's update saving them turns it on, nobody pressing `e`; and a session in its folder running its command whose first input, typed once the agent's prompt shows and not
sent, asks the agent to ask the user what to run and how often and save both with
`"$RAKUMUX_BIN" heartbeat update hb_… --prompt … --every …` (or `update_heartbeat`), then goes
into it (`heartbeats::setup_prompt`); `Esc` goes back, then shows the sessions. A click
selects a row, a second (a tap on a phone) does what Enter does. A heartbeat's runs, and the
sessions they started (`SessionView::run_session`), are never in
the session list, its tabs, the tab bar or the workspaces' counts (`SessionList::is_here`: they
wait aside with other workspaces' sessions); Heartbeats lists them: read whole, each run's row is
followed by its listed sessions (`App::beats_rows`, `RunRow`: `└`, the status mark, the name,
what it's doing and its folder; oldest first), which `↑`/`↓` and a click select like a run
(`BeatsView::session`), the session pane showing the one selected live, and Enter goes into;
in the list a heartbeat whose runs or their sessions wait for the user says `N waiting for you`
(`App::beats_waiting`). The run (or a run's session) gone into (from a
heartbeat read whole, or an Inbox card) is listed while it's worked in (`SessionList::open_run`,
from `App::reveal`), with `♥` before its name (`Icons::beats`), until the sessions are shown again
(`close_run`). A daemon without `heartbeats` gets "restart it (S)".

**Terminal panel.** `T` in Rakumux mode or Settings → Terminal panel opens the shown session's
terminal panel: a temporary daemon-owned login shell below or beside the main detail, without a
session record or list entry. Each session has its own panel (`App::terminal_panel` is the shown
tab of the session in view, `App::shown_session`; every other tab is kept in
`App::parked_panels` with its stream): selecting or going into another session hides this one's
panel, shells running, and shows that session's as it was left (open or hidden, on the tab it
showed), or none; the keys go back to the list if the panel had them. The panel's bar holds a
tab per terminal (` Terminal  1  2  + `, the shown one bold and underlined): `+`
(`Hit::TerminalPanelNewTab`, the only way; no key) opens another shell in the session's
directory as a new tab and focuses it, and a click on a tab (`Hit::TerminalPanelTab`) shows and
focuses it. A tab's shell exiting closes that tab (the panel shows the session's newest other
one); the last one's closes the panel. A deleted session's tabs end with it. With no session
shown, the panel belongs to none and works the same. `T` opens it where it was last placed (below by default); `|` opens it beside the
session, `-` below, or moves it there while it's open (the same shell; focused either way), and
on an open panel already there they do what `T` does. The placement is saved as
`sessions.terminal_panel` and Settings → Terminal panel placement switches it.
Beside (`screen::with_terminal_panel`, `layout::PanelPlacement`): the session, a one-column
divider, then the panel: the session at least `layout::PANEL_BESIDE_SESSION_MIN_COLS` (60)
wide and the panel `layout::PANEL_BESIDE_MIN_COLS` (40), about 60/40 until the divider is
dragged (its share kept for the window, as the height below is, within those minimums). It splits
only the detail, so it applies to Master detail and Tabs alike, and a docked
drawer stays right of the panel (list | session | panel | drawer): the drawer narrows towards
`FEED_MIN_COLS` to make room (`PaneSizes::panel_beside`), and where even that leaves less than
`layout::PANEL_BESIDE_DETAIL_COLS` (101) the drawer keeps its width and the panel shows below.
Beside fits from a 150-column window with the list beside the session (103 with it hidden).
Any detail narrower than that (narrow windows, phones, the list and the drawer on a 160-column
window) shows it below; `|` then says "No room beside: shown below", and a wider window puts it
beside again. Changing the placement resizes only the terminal with the keys, as a dragged
divider does.
It starts in the shown session's cwd, otherwise the current folder. `Focus::Terminal` routes keys,
paste, mouse and cursor only to that attachment, with a distinct TERMINAL MODE footer label.
The Rakumux key demotes it and returns to Rakumux mode; Esc returns to it, and T hides it.
The hide button keeps the streams and shells running. Exit/EOF closes the tab and releases its
terminal automatically; there is no session record to delete. Closing/reloading this UI ends
the panels' shells, never any Rakumux sessions. Drag its
divider (a row below, a column beside) to resize the split. The selected agent remains observed while the shell takes input;
only the focused terminal claims size, and scrolling an unfocused shell cannot resize the
agent. Short windows show the focused pane alone below (beside, both keep every row). A
session's panel is reused after hiding. Only the shown tab of the shown session is ever a
controller or claims a size; every other tab stays an observer, and its stream events and attach
results (each tab's epochs unique in the process) update it without touching focus, the footer
or the session's size (`App::with_parked`). All work uses SessionApi off the UI thread, with stale-result checks,
user-only daemon policy, passive emulators, bounded history and input-log privacy. In-place
daemon restarts preserve pane PTYs. Reconnects re-attach every tab as an observer until the user
refocuses;
they never create replacement shells implicitly. An older daemon reports that an in-place
restart is needed; no fallback creates a normal or hidden session.

Settings is one scrolling page without tabs (`help::ModalTab::Settings`) under a search field:
typing narrows it to the settings and actions whose section or name has every word typed
(`Backspace` deletes, `Esc` clears, then closes; `Space` changes the selected row while nothing
is typed), and the dialog keeps its size meanwhile. The settings come first (Account, where you
sign in and pair devices, then Appearance (Layout, Icons, Tips in the footer), Keyboard and App, whose Update
automatically turns automatic updates on and off and whose Session history opens the session
history modal, greyed out with a note to restart the server (S) against a daemon without
`session.history`), then under a `Keys`
rule every action and its keys, which `Enter` runs; `↑`/`↓` select among the rows shown; `→`
shows the selected row's note in a popover over the page (`←`, `Esc`, moving or `Enter` close
it), so the rows never shift; the wheel moves the selection. A setting that can't be changed
now is greyed out. Labels sit on the left and values and keys are
pinned to the right. It's sized from its rows: centred, its widest row plus 20 columns (48–100),
capped by screen width with a side margin, and as tall as its rows, up to 80% of the screen's
height, scrolling only as far as the selected row needs. Help's search field is over its tabs: `/` searches (`help::find`: every tab but
the license, every action with its keys and note, every setting with its note; every word typed,
those matching by name first, the words marked) and keys type until `Esc` ends it; `?`, `q`, `t`,
the digits and `j`/`k` do what they do in Help only while it isn't searched. Help retains its wider reading area
and tabs. Settings and the account dialog keep two columns of padding inside their border and a
row above and below (`components::dialogs::padding`: no columns on a phone, no rows under 20
rows). Dialogs stay above the one-row footer so the mode bar remains visible on short screens.

A drag over the session's terminal (the preview in Rakumux mode; in session mode while its
program doesn't take the mouse, or as observer) or the focused terminal panel selects its text
(`terminal_view/selection.rs`): in reading order, drawn reversed and kept to that pane (past its
edge, the nearest cell), from the history shown while scrolled back; letting go copies it over
OSC 52 (`Copied N characters`), and a click on the preview without moving goes in on release. A
program that tracks the mouse (Claude Code) gets the drag in session mode (the panel's, while the
panel has the keys), and keeps it until the button is let go wherever the pointer goes: past the
pane's edge (over the list, the footer) at its nearest cell, as a terminal reports a drag that
left its window (`App::mouse_grab`), so its selection ends there too. A program's own copy (OSC
52, Claude Code's copy on select) is relayed by the daemon to the session's controller only and
written out by that window (`App::write_clipboard`), never from a preview or another
window; a program's clipboard read (`OSC 52 ; ?`) is never answered. Shift-drag is the outer
terminal's own selection, across the whole window.

Embedded terminals (the detail, the terminal panel) draw a program's default colours
in the outer terminal's own (`terminal_view::DefaultColors::NATIVE`), not the Rakumux theme;
colours a program sets itself are kept. The daemon still answers OSC 10/11 colour queries with
Tokyo Night's (`vt::Colors`).

The Folders modal (`P`, Enter on or a click on the active Repos tab; `AppMode::Folders`,
`app/folders.rs`) lists All folders (ticked when there's no filter), then every folder that has
sessions (and the filter's), with name, path, branch and live/total; typing filters the rows.
`Enter` on a folder shows it alone under the Repos tab, on All folders every folder; `Tab`/`Space` tick several, and
then `Enter` shows the ticked folders plus the one under the cursor (`Tab`/`Space` on All folders
clears the ticks). `Esc` closes without changes. A typed folder path (starting with `/`, `~` or
`.`, or with a `/` in it) is offered as `+ Add folder` (or `+ Create folder`, confirmed with `y`)
with the folders that complete it listed below (`app/path_complete.rs`: folders only,
dot-folders once the name starts with `.`, capped reads); `↑`/`↓` choose one, Tab (or `→` at the
end of the query) completes the path with it, and Enter adds it (`add_project`) and shows it
alone, ready for new sessions. Forgetting a folder is CLI-only (`rakumux folders rm`).

The session history modal (`H`, Settings → Session history; `AppMode::History`,
`app/history.rs`, `components/history.rs`) reads the whole history once as it opens
(`SessionApi::history`, off the UI thread) and lists it most recently deleted first: name,
folder, agent (dropped first on narrow screens, then the folder) and how long ago, under a search
line; typing narrows it by name, folder, agent or branch (every word). `↑`/`↓` select, `Enter` or a
click restores the session (`SessionApi::restore`), selects it, revives it and goes into it;
`Esc` clears the search, then closes. Empty, it says `No deleted sessions` (or `No session
matches`). Against a daemon without `session.history`, `H` says to restart the server.

## Shell wrapper integration

A program can't change its parent shell's directory. When the TUI quits with `c` and a session
selected, it prints `cd "<session cwd>"` on stdout after restoring the terminal
(`RunOutcome::SwitchDirectory`, `main.rs`). No wrapper ships yet: the TUI draws on stdout, so a
shell function that captures it (`$(rakumux)`) would hide the UI; a working wrapper needs the
directory written elsewhere (for example a file named by a flag, not implemented). The daemon is
always spawned with its stdio detached, so capturing a client's output never waits on the daemon.

## Local builds

- Build: `./build.sh`, or `cd tui && cargo build --workspace --release` (binaries in
  `tui/target/release/`: `tui`, `rakumux-ptyd`, `rakumux-api`, `rakumux-mcp`).
- Run a checkout: `./rakumux.sh`, or `shell/rakumux-local.sh` (often aliased as
  `rakumux-local`): default root `$HOME/repos/rakumux` (override with `RAKUMUX_LOCAL_ROOT` or
  `--root`), `--worktree <name>` runs `<root>/worktrees/<name>/rakumux.sh`, and arguments after
  `--` pass through (`rakumux-local -- --debug`).
- Run fully isolated from your real sessions:
  `RAKUMUX_HOME=$(mktemp -d) tui/target/debug/tui --ptyd-path tui/target/debug/rakumux-ptyd`.
  `RAKUMUX_HOME` gives a separate registry, run dir, socket and therefore a separate daemon.

## Development rules

- Verify every change with end-to-end tests: the real binaries and daemon (`tui/crates/ptyd/tests/runtime_*.rs`
  and `*_e2e.rs`, `api/tests/api_e2e.rs`, `mcp/tests/full_stack.rs`, `tui/tests/`). Code review is not verification: no
  reviewer subagent, and no `/code-review`, `/simplify`, `/security-review` or `/ultrareview`.
- After each fix, run only its targeted end-to-end test(s), adding one if missing
  (`cd tui && cargo test -p <crate> <test_filter> --locked`). Confirm they pass; do not rerun the full suite per fix.
- Run the full checks only when ready to finalize or release: from `tui/`,
  `cargo build --workspace --locked`, `cargo test --workspace --locked --no-fail-fast`,
  `cargo fmt --all --check`, plus relevant shell/website checks. No new warnings.
- Tests never touch the real `~/.rakumux`: set `RAKUMUX_HOME` to a temp dir.
- Doc comments on public items, as in the contract files. Explicit errors; no `unwrap()`/`expect()`
  on daemon request paths (tests may).
- Program the TUI and CLI against `SessionApi`, and test them with in-memory fakes
  (`AttachStream::pair`, `EventStream::from_receiver`). Test the control layer with a fake
  `TerminalHost`, and the server with a fake `Control`.
- Only the daemon answers terminal queries; client emulators are always `vt::Emulator::passive`.
- Contract changes are additive only (new optional field, new method with a default, new variant).
- Never run `git`, tmux or shell services from the product; git context comes from reading `.git`
  files only.

## Contributor documentation

- `README.md`: installation, usage, and project links.
- `CONTRIBUTING.md`: development workflow and verification.
- `SECURITY.md`: private vulnerability reporting and trust boundaries.
- `PUBLISHING.md`: source-publication boundaries and release checklist.
- `api/README.md` and `api/openapi.yaml`: HTTP and WebSocket contracts.
- `mcp/README.md`: coding-agent tools and identity.
- `install/AGENTS.md`: packaging and release commands.
