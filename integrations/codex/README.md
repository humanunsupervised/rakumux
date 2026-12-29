# Codex

Use a Codex version with the documented native hooks framework:

```bash
rakumux session hook-config --agent codex
```

Merge the printed `hooks` entries into `~/.codex/hooks.json` (or `$CODEX_HOME/hooks.json`).
Append handlers to existing event arrays; do not replace other hooks/config. Restart Codex
inside Rakumux, open `/hooks`, and review/trust the new handlers. Do not bypass hook-trust
or tool-approval controls. Local/managed policy can disable hooks.

The command is `"${RAKUMUX_BIN:-rakumux}" session hook --agent codex`. Prompt submission
reports **working**, not a confirmed network request. Native events cover tool execution,
permissions, completion, interruption and actual subagent IDs. A compaction `SessionStart`
changes nothing; hooks carrying `agent_id` only keep that subagent counted. Older versions without hooks
retain screen detection; legacy completion notifications cannot supply full phase/subagent
data. Remove only the Rakumux handlers to disable.

The root hook's `cwd` reports Codex's current/last-used worktree on native events. The daemon
needs `session.working_directory`. Child-agent directories and tool argument paths are not
used as the main thread's worktree; no transcript is parsed to guess one.

- `hooks.rs` / `hooks.json`: native adapter and configuration.
- `detection.rs`: screen fallback.
- `questions.rs` tracks open dialogs and accepted asynchronous questions for Catchup.
  A tagged reply closes the items it names. An ordinary user prompt clears the queue.
  During a tool call, Codex may show an answer in its submission queue before logging it.
  The daemon matches a complete, unique question title in that queue to the posted item
  and shares its call ID and index. It waits for the log for ambiguous titles and all
  answer text. Recalling a queued answer makes the item available again.
- `recovery.rs`: root-thread lookup and safe resume flags.

Reference: <https://developers.openai.com/codex/hooks>.

### Shared Codex server

When Codex holds its own rollout open, Rakumux reads that file. A shared Codex server can
run hooks for every terminal with the credentials of the first session. On Linux, hooks for
the server's open rollouts update only the conversation identified on screen. An explicit
`session_bind` can select a thread. Otherwise the terminal title and folder must identify
a single unarchived user thread created
by the Codex TUI, and the shared server must have that rollout open. When a chat is resumed
from another worktree, its original folder must match the folder in the terminal title and
share the same Git directory with the launching worktree. Multiple matches are ambiguous.
Recovery uses the identified thread and skips the folder's most recently active thread as a
fallback while the shared server runs. Give the chat a unique name or start Codex with `--no-daemon` on
versions that support it.

Pending async questions flash an Action Required prefix on the terminal title. Both
phases keep the same thread binding. When the answer shortcut and open composer are visible,
the title alone does not block typing. A permission dialog still blocks submission.

The signed answer carries the question's call ID, item index, title and response.
The daemon checks these against the pending question and leaves existing drafts
alone. While Codex is working, Shift+Left opens the queued question. The daemon
pastes the answer only into the matching empty picker and checks the selection
before Enter. Codex records the structured reply itself. When the picker has
closed, or an older client answers a set together, the daemon submits the
question and answer as plain text. It never pastes the signed XML into the prompt.

The session chat accepts both legacy user events and completed `UserMessage` items. Assistant
text comes from response items so each reply appears once.
