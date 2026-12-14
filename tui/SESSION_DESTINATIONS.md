# Choosing where a Rakumux session runs

## What works today

In the TUI, press `n` or choose **+ New session**. Press **Enter** for **This machine**.
For **Sprite**, press **↓** then **Enter**, or click the Sprite row. `N` and the cloud shortcut
open the picker with Sprite selected. **Esc** cancels before creation. A previous choice never
changes the default. Heartbeats, CLI commands and the other clients keep their existing behavior.

| | This machine | Sprite |
|---|---|---|
| Terminal owner | The local user's daemon | The Sprite user's own daemon |
| Working directory | Current folder or selected worktree | The Sprite's checkout under its home, or its home when the checkout is missing |
| Files | Local files, including uncommitted changes | Independent persistent files. No automatic sync of edits, branches or worktrees |
| Tools and sign-ins | Local shell environment | Installed and authenticated on the Sprite |
| Compute | Local CPU, RAM and available devices | Resources available inside the remote VM |

### First launch and reuse

The TUI takes the normal session creation path after confirmation. Choosing Sprite looks up
the saved machine. If setup is needed, Rakumux offers to use a Sprites token, installs Rakumux
and starts its daemon and API there. The local daemon connects to the remote API over the
authenticated `/v1/daemon` WebSocket. It forwards input, output and session actions, and lists the
session under the local folder. The remote daemon owns the actual PTY and session state.
When enrolled, the remote status service handles cloud feed and replies independently.

When a repository has an origin and needs a checkout, Rakumux types a clone command for
review. You run it. GitHub access and agent sign-in belong to the remote environment. The
existing per-folder decision about copying `.env` files is separate from choosing a machine.
Use remote-specific credentials wherever possible. Services listening on local `localhost`
are not available at the Sprite's `localhost`.

One configured Sprite is reused. Two sessions there may edit the same files and compete
for the same CPU and memory. A local workspace ID has no meaning on the other machine.
The current integration requests a Sprite by name and URL configuration, without selecting
CPU, RAM or GPU capacity. Fly describes [persistent Linux VMs](https://docs.fly.io/sprites/)
and [usage pricing](https://fly.io/sprites/). Verify the resources of the actual machine
before assigning a workload.

The daemon already [releases idle connections](crates/ptyd/src/machines/mod.rs) and
[keeps a Sprite awake](crates/ptyd/src/control/keep_awake.rs) during active agent work.
The current [disconnect command](src/sprites.rs) forgets the connection and leaves the
Sprite and its disk on Fly. Everything below is proposed.

## Dev machine profiles

A **dev machine profile** is a named, versioned description of a working development
environment. It belongs to the user and outlives every machine built from it. Give it a
top-level **Dev machine profiles** entry in Settings. A folder can select a profile,
with **Default** used otherwise. The existing local launch still takes one Enter.

| Layer | What survives | Example |
|---|---|---|
| User profile | Approved tools, agents, settings, credential references and compute preferences | Default v13 with Codex, Node and ripgrep |
| Project | Repository requirements, lockfiles and a reviewed setup command | A pinned Rust toolchain for Rakumux |
| Task | Profile revision, source revision, session history and selected outputs stored outside the worker | A reviewed change and a build artifact |
| Sprite | Private writable files and processes for one task, retained only while needed | A temporary Linux worker for the change |

### Building a profile as you work

1. Offer to create **Default** from an opt-in, read-only inventory on a Mac or Linux
   machine. Start with explicitly installed developer tools and agents. Let the user
   review the list. A blank profile works too.
2. Compare subsequent inventories with the previous inventory on **that machine**.
   Collect additions and version changes for the next profile review. Show the originating
   machine and offer **Add to profile**, **Keep local** or **Ignore**. A package missing
   from one host never removes it from the shared profile. Use package metadata without
   logging terminal commands, environment values or credentials.
3. Before retiring a task Sprite, save its pending tool suggestions alongside the task
   record. A one-off install can become part of a later revision even after the Sprite
   is gone. Reviewing suggestions need not keep the worker running.
4. Resolve approved changes to pinned versions per operating system and architecture.
   Show incompatible requirements, such as Xcode on Linux, before placement. Offer to
   apply a reviewed change list on existing machines. Keep local edits and active tasks
   on their current versions until the user chooses to update them.
5. Build a clean Linux image or checkpoint from the approved revision and project
   requirements. Verify tools and setup before making it the default for new tasks.
   Keep the previous working revision available. Never use a live task disk as the
   shared template. Credentials, machine identity, sessions and edits stay out of it.

The daemon owns local inventory and placement. A later account sync can distribute
approved revisions between machines. Keep private hosted implementation in Rakumux
Cloud. Record each task's profile revision and requested source commit separately.
A user reviews and runs checkout commands. Each worker gets its own daemon, machine
identity and individually authorized runtime credentials.

## Temporary Sprites for independent tasks

Choosing **Sprite** for new independent work should allocate a clean worker from the
selected profile. A task may have multiple sessions. Reopening one or retrying setup
uses the same worker while it exists. A new task gets an independent checkout and its
own compute. Only Sprites explicitly created and managed by Rakumux for a task are
eligible for automatic deletion. Existing user-owned Sprites and registered machines
keep their current behavior.

| Event | Proposed behavior |
|---|---|
| Close a client, switch sessions or lose the connection | Keep work running. A disconnected client says nothing about task completion. |
| Agent finishes a turn, waits for input or becomes idle | Allow sleep when no work or attachment requires compute. A follow-up can wake the worker. |
| Close a session with `x`, exit its shell or delete its row | End that session. Keep the worker if another session or job still needs it. After the last one ends, start cleanup. |
| A single-run task reaches its declared completion condition | Start the same cleanup automatically after the last job finishes. |
| Resume during the recovery period | Cancel pending removal and reconnect to the retained worker. |
| Start again after removal | Recreate from the recorded profile, source revision and saved outputs. Show that this is a fresh process. |

### Cleanup after the last session

The owning daemon on the initiating machine records the task and its Fly resource ID.
It manages cleanup independently of open TUIs. On restart it continues pending cleanup
from its records. The worker cannot manage its own removal once asleep.

1. Save the task summary, session history needed for restart, profile suggestions and
   requested artifacts outside the Sprite, respecting session privacy. Confirm that
   source changes have been handed back. With today's read-only Git context, a matching
   commit cannot prove that edits are safe. Until a verified export is available, let
   the user confirm that work is saved or explicitly discard it.
2. Release application connections and keep-awake requests as soon as work permits.
   If handoff is incomplete or fails, retain the disk, show **Needs attention** and
   offer recovery. A failed upload or an unreachable machine never counts as success.
3. For interactive development, propose a **24-hour recovery period** after successful
   handoff. Show the deletion time and offer **Resume**, **Keep** or **Delete now**.
   For explicitly disposable jobs, such as a test run, remove the worker immediately
   after delivering its required results. The user can choose a different policy.
4. At expiry, check that the task is still finished, revoke worker credentials, remove
   the managed Sprite and confirm deletion before clearing its machine association.
   Retain the task record separately so history remains useful. If removal fails,
   show it as pending and retry. Do not wake sleeping workers just to list them.

Fly's [Sprites 2 beta](https://docs.fly.io/sprites/sprites-2/overview) supports forks
of a disk checkpoint and custom images. Use a durable fork for interactive tasks so
sleep preserves edits. Fly's ephemeral disks reset on cold start and only suit jobs
that can restart from scratch. Sleeping can still incur storage charges. The beta
requires a separate opt-in organization and uses a different API.

### First end-to-end trial

Start two tasks from the same profile and commit. Verify matching tools, independent
files and parallel builds. Close one client while its job runs. End one of two sessions
on the same task and verify that the other still works. Exercise a failed export,
resume during recovery, then complete the handoff and test automatic removal. Verify
the saved results, history and package suggestions after removal. Confirm the other
task and an existing registered Sprite remain untouched.

## Proposed TUI flow

Keep the two choices. For a managed task, show the selected profile and cleanup policy
on the Sprite row, for example `Sprite    Default v13 · Temporary`. For an existing
user-owned Sprite, show its name and the local daemon's connection state.
For example, opening a picker from a linked worktree might show

```text
  New session · rakumux

  › This machine    feat/session-destination
    Sprite          build-1 · idle
```

Use the local machine list only. Idle describes the connection. It says nothing about
the VM's power state, available memory or checkout. With no saved Sprite, use “Set up
Sprite”. The local path still takes one Enter and works while remote status is unknown.

After the user chooses Sprite, check the project **before** copying files or starting an
agent. Carry the selected worktree through setup. Today the Sprite path receives only the
folder, and the daemon looks for a directory with that folder's name. Selecting
`feat/session-destination` locally could open `main` remotely. Two unrelated projects
called `web` can also map to the same directory.

| Result of the remote check | What the user sees |
|---|---|
| Same repository and revision, checkout available | Open the shell directly. Show the Sprite and actual remote branch in the session list. Local edits stay local. |
| Different revision, or a session already using this checkout | Show the actual branch and any active sessions. Offer to use the existing checkout explicitly, open a setup shell for another checkout, or go back. |
| Missing checkout | Open the existing setup shell with the clone command ready for review. Keep first-time authentication on the Sprite. |
| Another repository or unverifiable identity | Show the target path and offer a setup shell in the remote home or Back. Keep the existing directory untouched. |
| Connection failed | Offer Retry and Back. Preserve the folder and worktree. |

The first UI change can show the machine name and connection state with today's
`MachineView`. Reliable checkout selection requires daemon support. Add a read-only
lookup after confirmation that returns the candidate path, sanitized repository identity,
branch, revision when known and sessions using that path. Compare the selected worktree
against that candidate. A branch name alone cannot establish revision equality.
An older daemon can offer the existing shell flow with the checkout labeled unverified.
Keep the local folder for grouping and pass the chosen remote path separately to creation.
The remote daemon validates that path. The TUI never runs Git or copies the local tree.

## How to distribute work

For the picker trial, use the existing reusable Sprite for a project's builds and tests.
Two checkouts on one Sprite still share compute. Once repeatable setup works, give
independent tasks separate Sprites and let idle Sprites pause between jobs.
Fly advertises [dynamic resources up to 8 CPUs and 16 GB](https://fly.io/sprites/yolo-mode/).
[Memory limits can vary by account](https://community.fly.io/t/requesting-the-16gb-sprites-memory-limit/29152).
Measure a real build before deciding how many jobs to place together.

The user can manage remote sessions from the local TUI. An agent in a local session can
only drive sessions on its own machine. For a lead agent that needs to direct several
remote agents using today's session API, run it alongside those agents on the same Sprite.
Cross-machine delegation would need an explicit permission design.

## Delivery order

1. **Make profiles first-class.** Start with read-only inventories, reviewed changes
   and versioned profiles. Test one profile across a Mac and an Ubuntu machine.
2. **Make the target explicit.** Show the saved name and connection state without waking
   a Sprite. Confirm that opening, canceling and choosing local issue no remote requests.
   After confirmation, show progress through connection and setup.
3. **Make project setup repeatable.** Use a user-approved project setup command and pinned
   tool versions. Match the repository by origin as well as folder name. Show the remote
   branch and commit before work begins. For independent edits, use a separate checkout per
   task or a separate Sprite. Let users review and run checkout commands. Use a pushed
   branch to hand work back. With multiple targets, scope environment file consent to
   the project and destination together. A second machine needs its own decision.
4. **Try two independent tasks.** Keep the task-to-machine assignment in the daemon.
   Use the existing machine registry and `CreateSession.machine` to route sessions. Test
   the same environment on two machines before introducing automatic placement.
5. **Automate cleanup.** Prove handoff, sleep, recovery and removal with managed
   workers before enabling automatic deletion. Preserve existing registered machines.
6. **Expose actual capacity.** Extend the daemon's machine view additively with timestamped
   CPU quota, free memory, free disk, device availability and active jobs. Show unknown
   values as unknown. Sample while connected so listing a paused Sprite does not wake it.
   For GPU work, register a host with a verified GPU, runtime and sufficient
   free VRAM. Run the model or GPU process on that host. Moving a shell that calls a
   hosted AI service moves only the local work, such as builds and tests.
7. **Recommend before automating.** Once capacity data is available, rank suitable machines
   by project readiness, resource headroom and wake cost. Keep the final choice manual and
   local by default. Measure time to a usable shell and failed starts before adding scheduling.

Implementation entry points are [the TUI](src/app/sessions.rs), [Sprite setup](src/sprites.rs),
[the Sprite dialog](src/app/sprite.rs) and [the daemon's machine registry](crates/ptyd/src/machines/mod.rs).
