# Antigravity CLI

Google's Antigravity CLI, `agy` (checked with 1.5.19). Most of it works with nothing installed;
its hooks add which conversation it shows (on macOS, where Rakumux can't read a process's open
files) and what it's doing between screens.

## Setup

```bash
rakumux session hook-config --agent antigravity --install
```

That writes a plugin of Rakumux's own, `~/.gemini/config/plugins/rakumux/` (`plugin.json` and
`hooks.json`), which Antigravity loads from its global customization folder: nothing of yours is
merged or changed. Without `--install` it prints the hooks. Restart `agy` inside a Rakumux session.
Remove the folder (or `agy plugin disable rakumux`) to turn it off.

The hooks run `"${RAKUMUX_BIN:-rakumux}" session hook --agent antigravity` on `SessionStart`
(**idle**: it fires with a conversation's first prompt), `PreInvocation` (**waiting for
response**), `PostInvocation` (**working**) and `Stop` (**done**; **waiting for agents** while
`fullyIdle` is false, a subagent or a background command still to wake it; **idle** after
`USER_CANCELED` or `ERROR`). They report the conversation (`conversationId`) and its folder
(`cwd`), never a prompt or a tool's input. Outside Rakumux they do nothing.

`PreToolUse` isn't hooked: Antigravity reads a hook's `{}` there as a refusal and denies the tool.
So its permission prompts and questions come from its screen (`approvals_on_screen`). A
subagent runs in a conversation of its own whose hooks don't name their parent; its input has no
`lastUserInput`, and it reports nothing, so the session keeps the conversation on screen.

## What Rakumux reads

- **Detection** (`detection.rs`): the process `agy`. Busy: the braille spinner line over the
  input box (`⡿  Generating...`, `⣷  Running command... 3s`), a queued message's footer, and
  `· 1 subagent(s)` after a resting footer. Waiting for you: the folder trust question, a tool's
  permission prompt (`Requesting permission for:`), a subagent's (`self needs approval for
  Bash`, `ctrl+k approve`) and its question dialog. At rest: the input box between its two
  rules. Fixtures from the real CLI: `tui/crates/ptyd/tests/fixtures/detect/antigravity_*`.
- **Which conversation:** the one the process holds `~/.gemini/antigravity-cli/presence/<id>.lock`
  open for (Linux; a subagent's it opens without a lock), else the one its hooks named, else
  (where open files aren't known) the folder's last (`cache/last_conversations.json`). Checked
  on every read, so `/new`, `/resume` and a rewind move it.
- **Lines, turn, reply and whole conversation** (`output.rs`, `transcript.rs`):
  `brain/<id>/.system_generated/logs/transcript_full.jsonl`, one step per line, appended as each
  finishes: what you typed (`USER_INPUT`'s `<USER_REQUEST>`, without what Antigravity adds after
  it), its thinking, text and tool calls (`Run: <its summary>`, `Write: src/app.rs`), and each
  call's result (the `GENERIC` step after it). What wakes it (`SYSTEM_MESSAGE`: a background
  command done, a subagent's message) is left out. The reply is what it said after its last tool
  call or wake-up. Its log names no tool calls, so each is named by its result's step: call `n`
  of step `p` is `p + 1 + n`.
- **Places** (`places.rs`): the files `write_file` and `edit_file` change, those `read_file`
  reads, a workflow's folder, and where `run_command`'s commands `cd` or `git -C`.
- **Resume** (`recovery.rs`): `agy <flags> --conversation <id>`, keeping
  `--dangerously-skip-permissions`, `--mode`, `--model`, `--effort`, `--agent`, `--add-dir`,
  `--project`, `--settings`, `--sandbox`, `--remote-agent` and `--log-file`; dropping a prompt
  (`-i`), `-c`, an older `--conversation` and `--new-project`. Its subcommands (`agy mcp …`,
  `agy acp`) and `-p` runs are typed back, never run.
- **Replies written back** are typed in as a bracketed paste and Enter (`expect_foreground:
  agy`). Typed while it works (never while it asks something), it queues them (`▸ … (alt+m to
  send immediately)`) and takes each at its next step, a prompt of its own in the log: mid-turn.
- **Questions answered from rakumux.com** (`questions.rs`): its `ask_question` call is followed
  in the log, and `session_answer` works its dialog by number (`numbered.rs`): an option's digit
  picks it and moves on, or ticks its box; Right leaves a page of boxes, Enter on the last one
  submits; the number after the options opens `Write-in...`, the text is typed and Enter saves it
  and moves on. It has no review: the last question's answer submits them all.
- **Heartbeats and new sessions from rakumux.com**: `agy --prompt-interactive "<prompt>"`
  (`command.rs`); `agy --dangerously-skip-permissions` runs without asking.
- New sessions never inherit what `agy` sets in its tools' shells (`ANTIGRAVITY_CONVERSATION_ID`,
  `ANTIGRAVITY_CSRF_TOKEN`, … `environment.rs`).

## MCP

```bash
agy mcp add rakumux rakumux-mcp
```

That adds it to `~/.gemini/config/mcp_config.json`. Antigravity starts MCP servers from its own
process, so `rakumux-mcp` gets `RAKUMUX_SESSION_ID` and `RAKUMUX_SESSION_TOKEN` and acts as the
session. A plugin's `mcp_config.json` in a folder's `.agents/plugins/` isn't loaded.

## Limits

- Antigravity's data folder is always `~/.gemini/antigravity-cli`; it has no variable to move it.
- Subagents aren't counted (their hooks don't name their parent); while one runs, the parent's
  `Stop` reports **waiting for agents** and its screen's `· 1 subagent(s)` reads as working.
- A subagent's conversation isn't read into the parent's chat.

## Checking it

Unit tests use the real CLI's screens and a conversation it wrote
(`fixtures/transcript_full.jsonl`, `fixtures/questions/`). `tui/crates/ptyd/tests/antigravity_e2e.rs`
runs the real daemon with a stand-in `agy` (`e2e.rs`): detection, the turn, its reply, the chat,
places, an answer to its question and revive. Against the real CLI, in a throwaway daemon
(`RAKUMUX_HOME` in a temp folder), with the plugin copied into a trusted folder's
`.agents/plugins/rakumux/`: a turn with a file written and a command approved, a reply typed
mid-turn (queued, then taken as the next prompt), resume after the session ended.

Reference: `agy --help`, `agy changelog`, and the guide it ships in
`~/.gemini/antigravity-cli/builtin/skills/agy-customizations/docs/hooks.md`.
