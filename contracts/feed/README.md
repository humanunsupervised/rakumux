# Agent feed wire contract, version 1

Canonical JSON Schema draft 2020-12 for the feed routes of rakumux.com: what agents said when
they finished a turn, and the whole chats those turns belong to (the user's prompts, the agents'
text, reasoning and tool calls, and the tools' output), uploaded by each machine's Rakumux status
service and read back by every machine of the same account. This directory contains contracts and development-only
conformance tests, not an HTTP server, database or local runtime.

## Routes and messages

| Route | Request | Success |
|---|---|---|
| `POST /api/v1/feed/entries` | [upload](upload.schema.json) | [accepted](accepted.schema.json) |
| `GET /api/v1/feed?after=SEQ&limit=N[&subagents=1]` | query only | [page](page.schema.json), increasing seq |
| `GET /api/v1/feed?before=SEQ&limit=N[&subagents=1]`, `GET /api/v1/feed?limit=N` | query only | [page](page.schema.json), decreasing seq |
| `POST /api/v1/feed/messages` | [chat-upload](chat-upload.schema.json) | [chat-accepted](chat-accepted.schema.json) |
| `GET /api/v1/feed/turn?entry=ID[&after=POSITION]` | query only | [turn](turn.schema.json), increasing position |
| `POST /api/v1/feed/replies` | [reply-upload](reply-upload.schema.json) | [reply](reply.schema.json) |
| `GET /api/v1/feed/replies?after=SEQ&limit=N&machine=NAME&session_messages=1&question_answers=1&choice_answers=1` | query only | [replies](replies.schema.json), increasing seq |
| `POST /api/v1/feed/replies/status` | [reply-status](reply-status.schema.json) | [reply](reply.schema.json) |
| `GET /api/v1/feed/replies/attachments/{id}` | path only | the file's bytes, not JSON (below) |
| `POST /api/v1/feed/sessions` | [sessions-upload](sessions-upload.schema.json) | [sessions-stored](sessions-stored.schema.json) |
| `POST /api/v1/feed/resources` | [resources-upload](resources-upload.schema.json) | [resources-stored](resources-stored.schema.json) |
| `POST /api/v1/feed/logs` | [logs-upload](logs-upload.schema.json) | [logs-stored](logs-stored.schema.json) |
| `POST /api/v1/feed/new-sessions/status` | [new-session-status](new-session-status.schema.json) | [new-session](new-session.schema.json) |
| `POST /api/v1/feed/session-deletions/status` | [session-deletion-status](session-deletion-status.schema.json) | [session-deletion](session-deletion.schema.json) |
| `POST /api/v1/feed/session-renames/status` | [session-rename-status](session-rename-status.schema.json) | [session-rename](session-rename.schema.json) |
| `POST /api/v1/feed/session-moves/status` | [session-move-status](session-move-status.schema.json) | [session-move](session-move.schema.json) |
| `POST /api/v1/feed/workspace-changes/status` | [workspace-change-status](workspace-change-status.schema.json) | [workspace-change](workspace-change.schema.json) |
| `POST /api/v1/feed/heartbeats` | [heartbeats-upload](heartbeats-upload.schema.json) | [heartbeats-stored](heartbeats-stored.schema.json) |
| `POST /api/v1/feed/heartbeat-actions/status` | [heartbeat-action-status](heartbeat-action-status.schema.json) | [heartbeat-action](heartbeat-action.schema.json) |
| `POST /api/v1/feed/updates/status` | [update-status](update-status.schema.json) | [machine-update](machine-update.schema.json) |
| `POST /api/v1/feed/pairings` | [pairing-open](pairing-open.schema.json) | [pairing](pairing.schema.json) |
| `POST /api/v1/feed/pairings/status` | [pairing-status](pairing-status.schema.json) | [pairing-proposal](pairing-proposal.schema.json) |
| `POST /api/v1/pairings/{pairing}/proposals` | [pairing-propose](pairing-propose.schema.json), no sign-in | [pairing-proposal](pairing-proposal.schema.json) |
| `GET /api/v1/pairings/{pairing}/proposals/{id}` | path only, no sign-in | [pairing-proposal](pairing-proposal.schema.json) |
| `GET /api/v1/feed/realtime` | header only | [realtime](realtime.schema.json) |
| WebSocket at the realtime `url` | bearer `token` | [poke](poke.schema.json) messages |
| `POST /api/v1/machines/credentials` | [machine-enrol](machine-enrol.schema.json) | [machine-credential](machine-credential.schema.json) |
| `GET /api/v1/machines/credentials` | header only | [machine-credentials](machine-credentials.schema.json) |
| `DELETE /api/v1/machines/credentials/{machine_id}` | path only | 204, no body |
| `POST /api/v1/machines/token` | no body; bearer: the machine secret | [machine-token](machine-token.schema.json) |

- **Logs:** a machine's own programs' warnings and errors, for the owner's log viewer:
  `{version:1, machine, release?, platform?, events}`, 1–100 events, each `{id, at, source (tui |
  daemon | api | mcp | account_service), level, component?, message}`, `message` at most 2048
  characters, masked on the machine and again by the cloud. Sent only while `GET /api/v1/features`
  says `logs: {level}`, which older releases ignore; an answer's `wanted: false` stops them. `id` is
  a ULID the machine made, so a retried upload stores nothing twice.
- **Upload:** `{version:1, machine, entries}` with 1–50 entries. Each entry is
  `{id, session:{id, name, folder?, branch?}, agent, conversation_id?, text, truncated,
  finished_at, position?}`; `position` is the turn's last message's in its chat (below).
  `id` is the ULID the local daemon gave the reply; the cloud keeps the first upload of an
  id and answers a repeat with the same `seq`, so retries never duplicate. `folder` is a
  folder's last path component, never a path; `branch` is the git branch the session's agent
  worked on when the turn finished (absent when detached or unknown; a chat upload leaves it
  out). `text` is at most **32768 UTF-8 bytes**;
  `truncated` says the reply was longer. `finished_at` is the machine's clock (Unix ms);
  the cloud may clamp it to its own receipt time.
- **Agents:** `agent` (`agent` in common) is one of `claude-code`, `codex`, `opencode`,
  `copilot`, `cursor-agent`, `pi`, `grok`, `kimi`, `droid`, `amp` and `antigravity` (Antigravity CLI, `agy`), wherever it's named
  (replies, chats, session lists, new sessions). A machine leaves out the replies and chats of
  any other agent, and lists its sessions with a `program` instead; the cloud must take an agent
  before machines send it.
- **Accepted:** every uploaded id with its `seq`, in upload order.
- **Page:** `{version:1, entries, latest_seq, more}`. `seq` is the account's arrival order, the
  only cursor: `after` syncs what arrived since, `before` pages back. The account's seqs are
  given in the order their uploads commit, so a reader that continues past the greatest seq it
  read (and past `latest_seq` once `more` is false) never misses one. `limit` is 1–200
  (default 50); the cloud may return fewer to keep the response small, with `more` true.
  `after` and `before` together are invalid. Each entry adds `seq`, `machine` and
  `received_at` to what was uploaded.
- **Chats:** a chat is one agent conversation on one machine: `(machine, agent,
  conversation_id)` for the account. `POST /api/v1/feed/messages` uploads 1–100 of its messages,
  `{version:1, machine, chat:{agent, conversation_id, session}, messages}`; each message is
  `{id, position, role, at?, parts}` with 1–64 parts, and uploading an id again replaces that
  message and its parts (OpenCode rewrites its messages as they stream). `role` is `user` (what
  the user typed), `assistant` (the agent's text, reasoning and tool calls) or `tool` (tools'
  output). A part is `text` or `reasoning` `{text}`, `tool_call` `{call_id?, name, input}` or
  `tool_result` `{call_id?, output, error?}`, each with `truncated?`; user text can hold **200,000 UTF-8 bytes**.
  Other parts keep their **65,536-byte** limit. Text allows tab, LF and CR. Tool input and output may be empty. Messages sort
  by `position`, then `id`. Claude Code and original Codex rollouts use byte offsets. When Codex
  continues a thread in a new rollout, the segment's creation time in microseconds plus the
  record ordinal orders its messages after earlier uploads. OpenCode uses its own order times
  1024 plus a block's index. The session is the one that last showed the chat.
- **Subagents:** a chat's messages may come from its subagents, the agents its agent started with
  a tool call (Claude Code's `Agent`, OpenCode's and GitHub Copilot's `task`), each working in a
  conversation of its own. Such a message carries `subagent: {id, call_id?, label?}` (`subagent`
  in common): `id` is the subagent's (at most 64 characters, unique in the chat), `call_id` the
  call that started it, in the main conversation or in another subagent's, and `label` what it
  was asked to do (its description, else its agent type; one visible line of at most 120
  characters). A message may leave out `call_id` and `label` once an earlier one gave them.
  Message ids stay unique in the chat (a subagent's start with its id), and a subagent's
  messages sort among themselves by their `position`, which is its own log's, never compared
  with the main conversation's. Its call ends, and the subagent with it, when the call has its
  result (failed with `error`); a subagent started in the background gets that result when it
  ends, not when it starts. A machine sends subagents' messages only once a `sessions-stored`
  answer `accepts` `subagents`, and gives each subagent at most 2 MiB of text, its parts cut at
  16 KiB. Readers that don't know `subagent` show the main conversation; the cloud keeps
  subagents' messages out of turns and prompts (`turn`, `open`).
- **Turn:** `GET /api/v1/feed/turn?entry=ID` gives the messages of the turn a feed entry finished:
  from the chat's last `user` message at or before the entry's `position` up to that position,
  increasing; `more` says it continues, and `after=POSITION` asks for the rest. An entry without
  `position` (an older machine) ends at its chat's last message at or before `finished_at`. No
  messages when the chat wasn't uploaded. At most 200 messages per answer.
- **Replies and threads:** the user can write back to any entry with a conversation id, from
  rakumux.com or a machine (`reply-upload`, `{version:1, id, entry, text, from}`; `text` at most
  **50,000 Unicode characters**, up to 200,000 UTF-8 bytes). A signed reply or first prompt
  allows 288 KiB of command JSON and a 768 KiB upload including its signature. The cloud stores it `pending` for the entry's machine, session, agent
  and conversation, with its `thread`: the entry that started it (an entry that answers a reply
  belongs to that reply's thread). The machine reads the account's replies after a seq
  (`replies`, naming itself with `machine`; a reply takes a new seq whenever it changes, and
  pending ones older than an hour are `expired` first) as often as the answer's `poll_ms` says
  (1000 while a reply that machine hasn't read yet waits for it, or the user has the website
  open, 15000 otherwise; within 1–60 s; a machine keeps its own pace when it's absent). An
  account's seqs are given in the order their changes commit, so a reader that continues past
  the greatest seq it read (and past `latest_seq` once `more` is false) never misses one. It
  types each pending one into its session when the session still shows
  that conversation and the agent waits for input (or works, for an agent that takes what's
  typed during a turn; never while it asks something), and reports `delivered` once the agent took
  it as a prompt or `failed` with a `failure` code (`reply-status`; only the reply's own machine,
  only a pending reply, or one that expired while the machine had it): `not_taken` when it was typed in but the agent's chat showed no new
  prompt within 30 seconds (typed while the agent worked: 30 seconds after the agent waited
  again), or another one (its Enter lost, the text in a menu). The
  agent's next finished reply there is uploaded with `reply_to`, and the cloud records it as
  the reply's `response` (once, and then delivered, even after it failed `not_taken`; another
  entry naming that reply is stored as an entry of its own, without `reply_to` or `thread`); page
  entries carry `reply_to` and `thread`. A signed-in machine takes
  replies wherever they were written; `not_accepted` comes only from older releases, which took
  replies written elsewhere only while a setting of theirs was on. `from` names the machine a
  reply was written on, for showing.
  Readers take a `failure` they don't know as a failure without a reason.
- **Session messages:** on rakumux.com or a machine the user can also write to a session that
  has no answer to reply to yet (a new chat, or one whose newest answer is in another chat): a
  machine sends `reply-upload` with `session: {machine, id}` in place of `entry`. It is
  stored as a reply without `entry` and `thread`, with the chat the session showed when it
  said one (`conversation_id`), and reaches only machines that read with
  `session_messages=1`, so an older machine never gets a reply it can't parse. The machine
  types it into the session once an agent runs there and waits for input, whatever chat it
  shows (never into a session without an agent: it waits for one), and reports it like a
  reply; the agent's next finished reply answers it (`reply_to`) and starts its own thread.
- **Answers to questions:** while an agent asks the user something in a dialog of its own (Claude
  Code's `AskUserQuestion`, GitHub Copilot's `ask_user`, Droid's `AskUser`, OpenCode's
  `question`, Grok Build's `ask_user_question`, Kimi Code's `AskUserQuestion` and Antigravity's `ask_question`: questions, each
  with its options, one or several to choose, and a free answer), the chat shows the question's `tool_call` without a result, and the session list shows
  the session `blocked`. On rakumux.com the user can then answer it: a session
  message with `answer` (`questionAnswer` in common), in that chat (`conversation_id`), naming the
  call (`call_id`) and giving each question's answer in the order asked (`question`, the labels of
  the `choices` made, and the free answer as `text`); its `text` says the answer, for showing. No
  files, and no reply names it (`response`, `reply_to`). The cloud sends it only to a reader that
  asks with `question_answers=1` and whose machine advertises `question_answers` (below), so a
  machine that would type it as text never gets one; it takes one to another agent's question than
  Claude Code's only for a machine that also advertises that agent's `question_answers.<agent>`
  (`copilot`, `droid`, `opencode`, `grok`, `kimi`, `antigravity`). Rakumux 0.1.39 answers Copilot's and Droid's
  under `question_answers` alone, so the cloud sends it no answers to theirs; it answers them
  again once updated. The machine gives it to the dialog only while
  the session shows that chat and its agent asks something, never to a prompt for permission or any
  other dialog: before any key it checks that the conversation's newest question without a result
  is `call_id` and that the screen shows its dialog, and it works the dialog from the screen,
  stopping at anything else. It reports `delivered` once the chat shows the question's result, or
  `failed`: `question_gone` when nothing was typed (answered or dismissed in the session first,
  another question asked, or its dialog not on screen), `not_taken` when keys went in but the
  dialog didn't take the answers as given (it may be partly answered there), and
  `conversation_changed`, `session_gone`, `private` or `refused` as for a reply.
- **Prompts with numbered options:** while an agent asks with a prompt of its own whose options
  are numbered (Claude Code's prompts for permission, `Do you want to proceed?` over `1. Yes` …
  `3. No`, and its plan to approve), nothing in its chat says what the prompt offers: the machine
  reads it off the session's screen and lists it with the session (`choice`, `choicePrompt` in
  common: its `title`, what it's about as far as the screen shows, `detail`, its `question` and
  the `options` picked as they are, each by its `number`; `key` names this very prompt), only to a
  cloud whose `sessions-stored` `accepts` `choices`, and only while the session is live and its
  agent asks something. On rakumux.com the user can then pick an option: a session message with
  `choice` (`choiceAnswer` in common: the prompt's `key` and the option's `number`); its `text`
  says the pick, for showing. No files, no `answer`, and no reply names it. The cloud sends it
  only to a reader that asks with `choice_answers=1` and whose machine advertises
  `choice_answers` (below). The machine picks the option, its number as one key, only while the
  session is live, not private, its agent asks something and its screen shows that prompt (the
  same `key`) offering that option; it reports `delivered` once the prompt left the screen, or
  `failed`: `question_gone` when nothing was typed (the prompt answered in the session first,
  another one asked, or none on screen), `not_taken` when the number went in but the prompt
  stayed, and `session_gone`, `private` or `refused` as for a reply.
- **Attachments:** on rakumux.com the user can attach up to 5 files of at most **4 MiB**
  (4194304 bytes) each to a reply or session message, which still has its `text`. The reply
  lists them as `attachments`, `{id, name, media_type, size}` each (`attachment` in common):
  `name` is one visible line of at most 128 characters and 255 UTF-8 bytes, never a path, `.`
  or `..`, and two files may share it; `media_type` is lowercase `type/subtype` without
  parameters, informational only.
  The cloud keeps each file only while its reply is pending, and sends a reply with attachments
  only to a reader whose machine advertises `reply_attachments` in its session list (below),
  so an older machine never gets one it would type without its files. The reply's machine
  fetches every file before typing anything, saves it under a directory of its own for that
  reply, and types the text followed by each file's absolute path; when a file can't be fetched
  or its length isn't `size`, it types nothing and reports `failed` with
  `attachment_unavailable`. `attachments` stays on the reply after its files are gone, so
  threads can still name them.
- **Attachment download:** `GET /api/v1/feed/replies/attachments/{id}`, authorized like the
  other routes, answers 200 with the file as raw bytes: `Content-Type:
  application/octet-stream`, `Content-Length` equal to the attachment's `size`,
  `Content-Disposition: attachment`, `X-Content-Type-Options: nosniff` and `Cache-Control:
  no-store`. A machine names the file from the reply's `name`, never from the response's
  headers, and doesn't trust `media_type`. An id the account doesn't have, of a reply that is
  no longer pending, or whose file was deleted is `invalid_request` with 404; other errors are
  as for every route ([error](error.schema.json)).
- **Sessions:** a machine's whole list of sessions now (`sessions-upload`, `{version:1,
  machine, sessions, at}`, at most 200; `sessionState` in common), replacing what was stored for
  it: a session left out is gone. Sent when the list changes and every minute meanwhile, so a
  machine that stops sending is known to be away. Each session says what the TUI's Status,
  Folders and App tabs group by: its name, folder name and branch, agent (or, without one of
  the three, the `program` the App tab files it under: an agent Rakumux doesn't name, its
  foreground program while it runs, else the one it started with; never a shell), `status` (`live` or
  `exited`; dead sessions aren't listed), `lifecycle`, the agent's `phase` when it reports one,
  the `conversation_id` it shows, `pinned` and `last_active_at`. Private sessions are never
  listed. The answer says how many are stored (`sessions-stored`), and with `accepts` what more
  the cloud takes in a list: a machine sends those only once an answer named them. Known:
  **`places`**, the 8 places a session worked in most recently (`sessionPlace` in common: a git
  working tree where it changed files; no `branch` while its HEAD is detached), most recent first, each `{name, inside,
  branch?, worktree?, edited, last_at}`: `name` is its path in the session's folder when it's
  there (`inside`; `.` for the folder itself), else its last path component, never an absolute
  path; **`output`**, a live session's agent's latest step as Rakumux's session row shows it
  (its reasoning, a tool call or its reply), one line of at most 300 characters, masked as chat
  text is, only for an agent the feed takes: it changes the list, which goes when it changes, at
  most every 3 s; **`choices`**, the prompt with numbered options a session's agent shows
  (`choice`, above), from a machine that advertises `choice_answers`; and **`subagents`**, subagents' messages in chat uploads (below). The upload also says what the machine
  handles beyond the first version of this contract (`capabilities`, at most 32 unique names
  matching `^[a-z][a-z0-9_.]{0,31}$`; absent from older machines): `reply_attachments`, it
  fetches a reply's attachments and gives the agent their paths; `resources`, it sends what it
  uses while rakumux.com asks (below); `delete_sessions`, it deletes sessions asked of it on
  rakumux.com (below); `rename_sessions`, it renames sessions asked of it on rakumux.com
  (below); `workspaces`, it lists its workspaces and moves sessions between them (below);
  `new_sessions`, it takes new sessions asked of it on
  rakumux.com (below); `new_session_agents`, it starts every agent in them, not only Claude
  Code, Codex and OpenCode (below); `new_session_agents.antigravity`, beside it, Antigravity
  too (below); `new_session_args`, it starts the agent with the request's
  arguments (below); `question_answers`, it gives answers written on rakumux.com to
  the questions Claude Code asks in its own dialog (above); `question_answers.copilot`,
  `question_answers.droid`, `question_answers.opencode`, `question_answers.grok`,
  `question_answers.kimi` and `question_answers.antigravity`, beside it, to those GitHub Copilot,
  Droid, OpenCode, Grok Build, Kimi Code and Antigravity ask too; `choice_answers`, it lists the prompts with numbered options its sessions' agents
  show and picks the option a session message names (above); `live_screens`, said by releases 0.1.93 to 0.1.96, which sent watched sessions' screens through the realtime worker (the cloud no longer asks for them). The cloud keeps the latest list and
  ignores names it doesn't know.
- **Resources (rtop):** while someone has rtop open on rakumux.com, every machine of the account
  says what it uses now. A replies read answers `resources_wanted: true` then (and only then);
  the machine sends `resources-upload` at once and every few seconds while each answer's
  `wanted` is true, and stops at false. An upload is `{version:1, machine, at, host, rakumux,
  sessions}`: the machine's CPUs, CPU share, memory in use and total, and network bytes a second
  (`host`); Rakumux's own processes by `role` with how many have it (`server`, `window`, `api`,
  `account_service`, `other`; readers show one they don't know as `other`); and each running
  session its session list has, by id, with how many processes it runs. Each part's `usage` is
  CPU as a percentage of one CPU, resident memory, and TCP bytes a second received and sent
  (absent where unknown); rates are the machine's own, from its last two readings. **No process
  names, command lines, arguments, paths or pids**, and never a private session (one the session
  list leaves out). The cloud keeps only each machine's latest upload, briefly, and shows it only
  while it's fresh. A machine that sends them says `resources` in its session list's
  `capabilities`.
- **New sessions:** on rakumux.com the user can ask one of their machines for a new session in
  one of the folders its session list names, a login shell there with one of the agents
  (`agent`, absent for the shell alone) started in it. The cloud stores the request (`newSession`
  in common, under an id it makes, so a request sent again is stored once) `pending` for that
  machine, and gives it only to a machine whose latest session list advertises `new_sessions`
  (and, for an agent other than `claude-code`, `codex` and `opencode`, `new_session_agents`
  too, and for `antigravity` also `new_session_agents.antigravity`, so an older Rakumux is never asked for one it would leave pending, and, for a request with
  `args`, `new_session_args`, so none starts the agent without them):
  its replies read (naming itself with `machine`) carries `new_sessions`, the requests still
  pending for it, oldest first, at most 20, with every read until reported or expired, whatever
  `after` says; they take no seq, so a machine takes each by its `id`, at most once. A request
  carries no path and no program: the machine finds the folder among the folders of the sessions
  it lists, by name (`folder_session`, a session the website listed in that folder, picks one of
  two folders with one name), never a private session's, and starts the agent's own program as
  its own user would. A request with an agent may carry its arguments (`args`: 1 to 32, each one
  visible line of at most 1024 characters and bytes, signed with the rest): the machine passes
  each to the agent as one argument, quoted so its shell expands nothing in it but a leading `~`
  (`~/notes` is the home folder's). What each agent takes is in `agent-commands.json` (below),
  for pages to suggest and check; a machine passes any argument on, known or not. It reports `new-session-status` (only the request's own machine, only a pending
  request, or one that expired while the machine was starting it, whose first prompt went
  when it expired): `created` with the session it started (`{id, name}`), which its next session list
  shows, or `failed` with why: `folder_unknown` (no listed folder of that name now, or several
  and `folder_session` doesn't say which) or `refused` (its daemon couldn't start it);
  `not_accepted` comes only from older releases, which started none while a setting of theirs
  was off.
  Readers take a `failure` they don't know as a failure without a reason. One still pending 10
  minutes after it was written is `expired`, so a machine that comes back later never starts
  sessions nobody is waiting for. When the request is written the cloud pokes the account's
  machines (and wakes an enrolled one, below), as for a reply. rakumux.com may also take a first
  prompt with a request that names an agent; it never goes to the machine with the request: once
  the machine reports the session `created`, the cloud writes it to that session as a session
  message (above), which the machine types in like any other.
- **Deleting sessions:** on rakumux.com the user can ask the machine that lists a session to delete
  it. The cloud stores the request (`sessionDeletion` in common, under the id the page made, so a
  request sent again is stored once) `pending`, only for a session that machine's latest list
  names and only when that list advertises `delete_sessions`. The machine's replies read (naming
  itself with `machine`) carries `session_deletions`, its requests still pending, oldest first, at
  most 20, with every read until reported or expired, whatever `after` says; they take no seq, so
  a machine takes each by its `id`, at most once. A request carries no path and no command. The
  machine deletes only a session it lists to rakumux.com (never a private session or another
  machine's), as its user would, so the session ends and goes to its session history, and reports
  `session-deletion-status` (only the request's own machine, only a pending request, or one that
  expired while the machine was deleting it): `deleted`, or `failed` with why (`not_listed` or
  `refused`). Readers take a `failure` they don't know as a failure without a reason. One still
  pending 10 minutes after it was written is `expired`. When the request is written the cloud
  pokes the account's machines (and wakes an enrolled one, below), as for a reply.
- **Deleting the Exited group.** A machine advertising `delete_exited` alongside
  `delete_sessions` can take one signed request for up to 200 sessions in that
  group. The optional `exited` list on a deletion contains their distinct ids,
  with `session` first. The device signs the whole list as `sessions` in a
  `delete_exited` command. Only listed, unpinned, exited sessions are eligible.
  Each deletion rechecks the session under the daemon lock. A session that
  restarted stays running. The machine reports `deleted` only when all succeeded.
  On failure the client refreshes the list to show which sessions remain.
- **Renaming sessions:** on rakumux.com the user can ask the machine that lists a session to rename
  it. The cloud stores the request (`sessionRename` in common, under the id the page made, so a
  request sent again is stored once) `pending` with the new name (`sessionName`: one line, at most
  64 characters, trimmed), only for a session that machine's latest list names and only when that
  list advertises `rename_sessions`. The machine's replies read (naming itself with `machine`)
  carries `session_renames`, its requests still pending, oldest first, at most 20, with every read
  until reported or expired, whatever `after` says; they take no seq, so a machine takes each by its
  `id`, at most once. A request carries no path and no command. The machine renames only a session
  it lists to rakumux.com (never a private session or another machine's), as its user would, so
  automatic titles leave that session alone from then on, and reports `session-rename-status` (only
  the request's own machine, only a pending request, or one that expired while the machine was
  renaming it): `renamed`, or `failed` with why (`not_listed`, `name_taken`: another session of its
  folder has that name, or `refused`). Readers take a `failure` they don't know as a failure without
  a reason. Its next session list carries the new name. One still pending 10 minutes after it was
  written is `expired`. When the request is written the cloud pokes the account's machines (and
  wakes an enrolled one, below), as for a reply.
- **Workspaces:** a machine's sessions may each be in one of its workspaces, named by the user
  (`workspaceName`: one line, at most 64 characters, trimmed, unique on the machine), or in none.
  A machine that says `workspaces` sends, once the cloud accepts `workspaces` (`sessions-stored`),
  every workspace it has (`workspaces`, by name, empty ones too, at most 100) and each session's
  (`sessionState` `workspace`, absent for none); pages put workspaces of one name on several
  machines together. On rakumux.com the user can ask the machine that lists a session to move it
  to a workspace, or out of any. The cloud stores the request (`sessionMove` in common, under the
  id the page made) `pending`, only for a session that machine's latest list names and only when
  that list advertises `workspaces`. The machine's replies read (naming itself with `machine`)
  carries `session_moves`, its requests still pending, oldest first, at most 20, with every read
  until reported or expired, whatever `after` says; they take no seq, so a machine takes each by
  its `id`, at most once. The machine moves only a session it lists to rakumux.com, making a
  workspace of that name when it has none, and reports `session-move-status`: `moved`, or
  `failed` with why (`not_listed`, `refused`, or its signature's). Its next session list carries
  the session's new workspace. One still pending 10 minutes after it was written is `expired`.
  When the request is written the cloud pokes the account's machines, as for a reply. A workspace
  made on rakumux.com before any session is in it is the account's own until a session is moved
  into it: no machine is asked to make an empty one.
  A machine advertising `pin_sessions` alongside `workspaces` also accepts signed moves
  into and out of Pin. These use the same queue and reports. The request carries
  `pinned` (true or false) and omits `workspace`. The device signs `pin_session`
  for the session id and desired flag. The machine sets that flag through the daemon,
  preserving the workspace, and its next session list reflects the change.
  Once the cloud accepts `answered_questions`, the machine can include up to 32
  recent Codex question items answered in a live session. Each item names a
  `call_id` and a zero-based `index` within the session's `conversation_id`.
  Codex can queue an answer while a tool runs. The cloud stops offering that item
  immediately and reads the answer itself from the chat once Codex records it.
  Each list replaces the previous set, so recalling a queued answer can reopen
  the item. A recorded answer in the chat keeps that item closed.
  A machine advertising `session_models` can switch an idle Codex, Claude Code or
  OpenCode session to a different model. Once the cloud accepts `session_models`, the
  session list can carry `models` with up to 20 names and the current selection when
  known. The device signs `set_session_model` with `session` and `model` (agent, name,
  conversation_id or null). The request uses the same queue and reports, without
  `pinned` or `workspace`. The machine checks the foreground agent, conversation and
  empty composer and only reports success after the agent confirms the change.
  When both ends support `session_reasoning`, `models.reasoning` lists the available
  levels and optionally the current one. The optional `by_model` maps listed model
  names to their levels so the picker can update before Send. A `sessionModel` can name a model, a
  reasoning level, or both. A paired device can sign `reply_with_model` with the
  normal reply fields plus `model`, a `sessionModel` bound to that conversation.
  The selected settings stay in the signed command. The machine holds the message
  in order until its agent is idle, checks the settings and the agent's confirmation,
  then submits the text. A refused change fails the reply without typing its text.
  Older machines refuse the unfamiliar command. Question and choice answers always
  use the ordinary reply command.
  A machine that also says `workspaces.edit` renames and deletes its workspaces asked on
  rakumux.com: the cloud stores one request per machine that has a workspace of that name
  (`workspaceChange`, `pending`, under an id the page made for each), and the machine's replies
  read carries `workspace_changes` (at most 20, until reported or expired). A rename (`name`, the
  new name) fails `name_taken` when another of its workspaces has it; a delete leaves the
  workspace's sessions in none. It reports `workspace-change-status`: `done`, or `failed`
  (`not_found`, `name_taken`, `refused`, or its signature's). One still pending 10 minutes after it
  was written is `expired`.
- **Signed commands:** what rakumux.com asks of a machine is carried out only when a device the
  user paired with that machine signed it, so whoever can write to rakumux.com, its database or
  its deploys can't make a machine act. A machine that says `signed_commands` in its session list
  sends its id (`machine_id`, as in `X-Rakumux-Machine-Id`) and its devices (`paired_devices`:
  each key's id, format and name, never its public key). A **command** is a JSON object, signed
  as its exact bytes: `{v: 1, kind, machine, id, at, expires, ...}`, where `machine` is the
  machine's id, `id` the request's (the reply's, the new session's, the deletion's, the rename's, the move's),
  `at` when it was signed and `expires` when it stops being good (Unix ms, at most
  an hour after `at`; a machine allows a signer's clock 5 minutes ahead of its own). By kind, the
  fields a machine compares with what it's asked (a field left out must be absent there too):
  `reply` (every row of the replies read: a reply, a session message, an answer, a pick):
  `session`, `entry`, `text`, `answer`, `choice` as the reply has them, and `attachments` as
  `[{name, sha256}]` (the file's SHA-256 in lower-case hex, in the reply's order), which the
  machine checks against each file it downloads before typing anything; `new_session`:
  `folder`, `folder_session`, `agent`, `args` (the request's arguments, absent without them) and
  `prompt`, the first prompt asked for with it (the
  session message rakumux.com writes with that prompt once the session is `created` carries the
  same `signed`, and the machine takes it only into the session it started for that request);
  `pin_session` covers `session` and the boolean `pinned`.
  `delete_session`: `session`; `rename_session`: `session`, `name`; `move_session`: `session`, `workspace` (null for none); `workspace_change`: `workspace`, `action`, `name` (null for a delete); `heartbeat_action`:
  `heartbeat`, `action` (`signed` on the heartbeat action; only `pause` is carried out); `update`:
  `version` (0.1.62 only: no update is asked of a machine any more). The signature (`signed` on
  the request, `signedCommand` in common) is a WebAuthn assertion of a passkey for the signer
  site (`https://rakumux-sign.com`; its challenge the command's SHA-256, user presence and
  verification both set) or an ECDSA P-256 signature over the command by the phone app's key.
  The cloud checks that a signed request's fields are the command's (else `invalid_request`,
  400), stores `signed` as written and passes it on unchanged. A machine that also says `signed_only`
  refuses every unsigned request, a device paired with it or not (until one is, it carries out
  nothing asked on rakumux.com), heartbeat actions included; the one exception is a reply written
  in its own TUI, which it knows by its id. An older machine with no paired device carries out an
  unsigned request as before; once it has one, it refuses an unsigned one (`unsigned`), one a device it hasn't paired signed (`unknown_device`), one whose signature
  doesn't hold or whose command doesn't say what it's asked (`bad_signature`), and one signed
  over an hour before or ahead of its clock (`expired`): each kind's failure has these four. Pages and the app never write a
  command unsigned: the cloud refuses one written without `signed` (403 `forbidden`), except a
  reply a machine writes (`from`) to one of its own sessions.
- **Phone terminals.** Once `sessions-stored` accepts `phone_terminal`, a machine that enabled
  `rakumux remote terminal on` can name its Tailscale Serve address as `terminal_address`
  on its paired P-256 phones. The address is a hostname and port such as
  `studio.example.ts.net:7338`. It has no credential. The account's session list passes it to
  the phone. The phone opens a separate WebSocket directly to that machine and signs a fresh
  challenge for the session there. The feed never carries terminal frames, input or this signature.
  See [the direct terminal protocol](../../api/README.md#paired-phone-terminal).
- **Pairing:** a device is paired at the machine. The machine shows a one-time code
  (`ABCD-EFGH-JKMN`: Crockford base32, 60 bits, good five minutes, one try) and the signer
  site's link `https://rakumux-sign.com/pair#CODE` (also as a QR code, which the phone app
  scans); it opens the pairing under the code's first group, the pairing's id
  (`POST /api/v1/feed/pairings`, `pairing-open`; `pairing_taken`, 409, when another machine's
  open pairing has that id, and the machine shows another code). The device makes its key and
  sends it (`POST /api/v1/pairings/{pairing}/proposals`, `pairing-propose`, without a sign-in,
  from the signer site's origin) with its tag: HMAC-SHA256 keyed with the whole code (capitals,
  no dashes) over `rakumux-pair-v1`, the pairing's id, the key's id, its format, its public key
  and its name, one per line (`\n`), base64url. The cloud keeps the first proposal for an open
  pairing (another, or one for a pairing that isn't open, is `pairing_closed`) and the machine's
  replies read brings it (`pairings`). The machine checks the tag (a wrong one ends the
  pairing: `wrong_code`), shows the device's name and fingerprint (the first 6 bytes of the
  public key's SHA-256, as `ab12 · cd34 · 9f0e`), which the device shows too, and pairs it only
  when its user says yes there; it reports `pairing-status` (`paired`, or `failed` with
  `wrong_code`, `expired`, `refused`, `full` or `cancelled`), and the device reads where its
  proposal is (`GET /api/v1/pairings/{pairing}/proposals/{id}`, `pairing-proposal`, without a
  sign-in). The rest of the code never reaches the cloud: it's in the link's fragment, which
  browsers don't send. A proposal not reported within ten minutes is `expired`.
- **Heartbeats:** a machine whose daemon runs heartbeats (tasks on a clock, each run a new
  session) says `heartbeats` in its session list's `capabilities`. Once a `sessions-stored` answer
  `accepts` `heartbeats`, it uploads its whole list of heartbeats (`heartbeats-upload`, at most 50,
  `heartbeatState` in common: name, folder name, agent, schedule in the machine's local time,
  whether it's on or its agent is still setting it up (`awaiting_approval`, a name kept from releases up to 0.1.87, where it meant the user's approval), who made it, its command and task masked as chat text, when
  it runs next and its last run), replacing what was stored, when the list changes and every 10
  minutes meanwhile, and marks each session that is a heartbeat's run (`sessionState` `heartbeat`).
  Once an answer also `accepts` `run_sessions`, it marks each session a run's session started (or
  one of that run's sessions started) with the run it belongs to (`sessionState` `heartbeat_run`):
  like runs, those are in no list of sessions but under their run in Heartbeats. Never a path. On rakumux.com the user can ask the machine to `pause` one. The contract also
  carries `enable` (approving or turning one on) and `run` (a run now), but a machine refuses both
  (`refused`, nothing asked of its daemon): whoever can write to rakumux.com could otherwise have a
  command run there, so heartbeats are approved, turned on and run only on the machine itself
  (releases before 0.1.61 carry them out). The cloud stores an action
  (`heartbeatAction` in common, under the id the page made) `pending`, only for a heartbeat that
  machine's latest upload lists and only while its session list advertises `heartbeats`; an `enable`
  carries the `updated_at` the user saw. The machine's replies read carries `heartbeat_actions`, its
  actions still pending, oldest first, at most 20, with every read until reported or expired,
  whatever `after` says; it takes each by its `id`, at most once, as its user would, and reports
  `heartbeat-action-status`: `done` (with the run's `session` for `run`), or `failed` with why
  (`not_listed`; `changed`: an `enable` whose heartbeat changed since that version, nothing enabled;
  `incomplete`: no command, task or schedule; `refused`: the daemon refused, or an `enable` or `run`). Readers take a `failure` they don't know as
  a failure without a reason. Its next upload carries the change. One still pending 10 minutes after
  it was written is `expired`. Writing one pokes the account's machines, as a reply does.
- **Releases and updates:** every replies read may say `release` (`{version}`), the newest
  stable Rakumux release rakumux.com knows of: GitHub's latest release, read again every few
  minutes and as one is published. A machine's account service passes it to the TUIs, which offer
  the update. A session list says the machine's own `rakumux_version` (absent from a development
  build). **A machine updates only from itself** (its TUI's `U`, or automatic updates there):
  rakumux.com asks no machine to update, since whoever can write to it could otherwise have every
  machine install something. Releases up to 0.1.62 said `remote_update` in `capabilities` and
  installed the release a replies read's `updates` asked of them (`{id, version}`, at most one;
  `machineUpdateState` in common), reporting `update-status` (`installing`, then `updated`, or
  `failed` with why: `unsupported`, `install_failed`, `restart_failed`; the answer the stored
  update, `machine-update`); the cloud no longer sends `updates` to any machine, and from 0.1.63 a
  machine neither says `remote_update` nor reads `updates`. The fields, the capability and the
  status route stay in the contract for those releases; an update asked before is still taken as
  reported, and one not reported done within 15 minutes is `expired`.
- **Pokes:** instead of reading its replies every few seconds, a machine can be told when to.
  `GET /api/v1/feed/realtime` (the machine id header required, else `invalid_request`) gives a
  WebSocket `url` and a `token` that admits that machine of the account once, before
  `expires_at` (a few minutes); a cloud that offers no pokes answers `invalid_request` with
  404, and the machine reads at `poll_ms` as before and asks again much later. The machine
  connects with `Authorization: Bearer <token>` (never in the URL) and keeps the connection:
  it may send a text `ping` (answered `pong`) to keep it alive, at most every 30 s (anything else
  it sends is ignored: releases 0.1.93 to 0.1.96 send a `hello` as it opens), and takes a
  connection silent for 90 s as gone. The server sends a `poke` when anything the account's
  machines read about replies changes (a reply or session message written, reported, expired
  or answered, or a new session asked for) and when the account's website comes into use; it carries nothing else. On a
  poke the machine reads its replies at once. While connected, it reads at `poll_ms` only
  while that is 1000 (someone is watching, or replies are busy), and otherwise once a minute in
  case a poke was lost. The server closes with 4000 when the same machine connects again, 4001
  when a connection is a day old (connect again, with a new token) and 1008 when it refuses;
  the machine reconnects with a new token, backing off from 1 s to a minute.
- **Machine id:** a machine sends its own id with every request, `X-Rakumux-Machine-Id`: a ULID
  it keeps, so two of the account's machines with one name are told apart. The first id to send
  a session list under a name holds that name. A request from another id that names it (`machine`
  in an upload, a reply status or the replies read) is `machine_taken` (409) and changes nothing;
  that machine then takes another name. A request without the header (an older machine) is never
  checked, and an id that isn't a ULID is `invalid_request`. An enrolled machine (below) takes a
  name only while no machine holds it, not one an older machine listed under without an id.
- **Enrolled machines:** a machine with no sign-in of its own (the user's Fly Sprite) gets one
  from a signed-in machine of the account. That machine enrols it (`machine-enrol`: the id and
  name it will use, and optionally a `wake_url`) with its Clerk token and gets its **machine
  secret** (`rkm_…`) once; the cloud keeps only its hash, one live secret per machine (enrolling
  it again revokes the earlier one), and `DELETE` revokes it. The enrolled machine trades the
  secret (`POST /api/v1/machines/token`, the secret as bearer, its id as
  `X-Rakumux-Machine-Id`) for an **access token** (`rkma.v1.…`) good for 15 minutes, and sends
  that on its other requests, with its id, which must be the one it was enrolled with. A
  revoked or unknown secret, or another id, is `unauthenticated`; at most 60 exchanges an hour
  per secret (`rate_limited`). An access token reaches what a machine does and nothing else:
  the features read, AI session titles, the uploads (entries, messages, sessions, resources) as its own
  machine, and its own replies (the replies read with `machine` set to the name it holds, their
  status and attachments), the status of the new sessions asked of it, and the realtime token; the feed and turn reads, writing replies,
  changing features and the credential routes are `forbidden`. When a reply or session message
  (or a new session) is written to an enrolled machine with a `wake_url`, the cloud sends `GET <wake_url>/v1/health`
  (no credential, at most every 10 s) to wake it: a paused Sprite reads nothing until something
  connects to it.
- **Ending a sign-in:** a terminal signing out revokes its refresh token (and its access token,
  where the issuer can) at Clerk's advertised `revocation_endpoint`. Clerk's access tokens are
  JWTs it can't revoke, so the cloud also refuses, as `unauthenticated` (401) with the header
  `X-Rakumux-Signed-Out` (`signed_out` or `deleted`), a Clerk access token issued (`iat`) before
  the account last signed out all terminals (its Account page), and every token, an enrolled
  machine's too, of a deleted account; on every route here, the features read and AI titles. A
  machine told so signs out and revokes its sign-in rather than renewing it; one that ignores the
  header (an older release) is refused until it renews its token. An enrolled machine's own
  credential ends only when it's revoked (above). A server may act on what it read of an account
  up to a minute earlier.
- **[Error](error.schema.json):** `{error:{code, message, retry_after_seconds?}}`, one static
  message per code: `invalid_request` (400, or 413 for an oversized body), `unauthenticated`
  (401), `forbidden` (403: a route the caller may not use, such as an enrolled machine's token
  on one it doesn't reach; before the feed was always on for a signed-in account, also the
  account's Feed switch off), `machine_taken` (409: another
  machine holds the name, above), `rate_limited` (429) and
  `unavailable` (503). Retry delays are 1–86400 seconds, only for the last two. A turn, reply
  upload or reply status naming an entry or reply the account doesn't have is
  `invalid_request` with 404; a reply to an entry without a conversation id is
  `invalid_request` (400), and one to an entry that isn't the newest of its session (its
  machine's and session's latest by `finished_at`, then `seq`) is `invalid_request` with 409:
  only a session's newest message can be answered. A session message to a session its machine
  doesn't list is `invalid_request` with 404, and to one that runs no agent or has ended
  `invalid_request` with 409. A repeated upload of a stored reply still
  answers with the stored reply, whatever its entry or session says now: a writer that sends a
  reply again with the same `id` (its answer lost) stores it once. A new session's status naming
  a request the account doesn't have, or (from an enrolled machine) another machine's, is
  `invalid_request` with 404. An attachment download whose file is gone is `invalid_request`
  with 404 (above).

Every object rejects additional properties. Authorization is the terminal's Clerk OAuth
access token, or an enrolled machine's access token (above), in the `Authorization` header,
never the body; browser cookies and `Origin` requests are refused, except on the two
`/api/v1/pairings/` routes, which take no sign-in and allow the signer site's origin. The user is the verified
token's subject, never a body field.

## Validation boundaries

1. Bound the raw body before parsing: the upload's `x-maxBodyBytes` (1 MiB) on the server,
   the page's (2 MiB) on the client, 4 MiB for a chat upload and a turn. Reject malformed UTF-8 or JSON, a byte-order mark and
   duplicate member names. Read an attachment download as bytes, never parsed: at most the
   attachment's `size` (4 MiB at most), and any other length is unavailable.
2. Implement `maxUtf8Bytes` as an assertion on the decoded string's UTF-8 length.
   `maxLength` counts code points, not bytes.
3. Apply the schemas without coercion, defaults or removing extra fields.

## Agents' arguments

[`agent-commands.json`](agent-commands.json) lists, for each agent a new session can start, the
program the machine runs for it, the arguments worth suggesting as the user writes them, and
every option its command line takes
(`{version: 1, agents: [{agent, program, arguments: [{flag, value?, values?, about, repeats?}], options: [{names, takes?}]}]}`:
`value` names what an option takes, absent for a switch; `values`, the values it's known to take;
`repeats`, it may be given more than once). `options` holds each option the agent's own `--help`
lists (and the few it hides that it was seen to take), by all its names (`["-m", "--model"]`),
with what follows it: `value`, `optional` (a value or none), `values` (one or more), `optional-values`
(any number), absent for a switch; pages refuse an argument that isn't one of them, or a word
that isn't one's value, and take `--name=value` too. It is generated from Rakumux's own table
(`integrations/commands.rs`, the one the TUI's New heartbeat form suggests from), and a Rakumux
test fails when they differ (`RAKUMUX_UPDATE_CONTRACTS=1` rewrites it). It is not part of the
wire: pages show agents by their program's name, suggest from it and check against it, and a
machine passes any argument on.

## What is not in it

No terminal output, full paths (beyond what the chat's own text holds), account ids or
credentials, and no commands for a machine to run: a new session names a folder by its name and
an agent from a fixed list, whose own program the machine starts, with the arguments a paired
device signed when there are any. Files attached to replies travel only through the attachment download, never in a
JSON body, and only from rakumux.com to the reply's machine. Schemas reject such fields, not
secrets inside the text: the status service sends replies and chats only while signed in, never
a private session's, and masks keys, credential assignments, URLs' passwords and tokens in every text first
(best effort).

## Conformance tests

From `contracts/feed/`, with Node.js 22 or newer:

```sh
npm ci --cache .npm-cache --ignore-scripts --no-audit --no-fund
npm test
```

AJV **8.20.0** is the sole development dependency, as in `contracts/session-status/`.
Tests use local schemas and the synthetic fixtures in [`fixtures/`](fixtures/) only.
