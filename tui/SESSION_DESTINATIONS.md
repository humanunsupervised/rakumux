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

## Proposed model for independent tasks

Keep the two choices in the picker. After the user chooses Sprite, Rakumux should be
able to place work without asking them to pick or maintain a server. Start with one
independent task per new remote session. Reopening that session returns to its existing
machine and files. A second shell for the same task could explicitly join it later.

| What the user does | Where the work goes |
|---|---|
| Start an independent task | Give it a clean copy of the project's environment and its own writable checkout at the requested commit. |
| Retry setup for that task | Continue on the machine already assigned to the task. Recheck each setup step and skip completed work. |
| Resume a session | Reconnect to its daemon. Preserve edits, agent history and installed tools. |
| Close the TUI | Leave the task alone. Closing a client never deletes a Sprite. |
| Finish a task | Keep the machine until the user has saved the results elsewhere and explicitly retires it. |

Keep the environment definition in the repository. Pin the system image, toolchain,
agent versions, dependency lockfiles and setup command. A prepared image or checkpoint
can speed up provisioning. It should be possible to rebuild it from the definition.
Only share a clean baseline. Leave credentials, machine identity, session data and
task edits out of it. Start a distinct daemon and enroll each machine separately.

Record the environment version and requested source commit separately. Two tasks on
different branches can use the same toolchain. Verify both before marking a task ready.
The user reviews and runs any required checkout command. Rebuilding the environment
alone cannot recover uncommitted edits or a live terminal.

Fly's [Sprites 2 beta](https://docs.fly.io/sprites/sprites-2/overview) supports independent
forks of a disk checkpoint and custom images. A durable fork per task would let a user
resume work after the machine sleeps. An ephemeral disk resets on a cold start, making it
a candidate for disposable tests. The beta has a different API and requires a separate
opt-in organization. Keep the current integration working while testing this separately.

The first experiment should start two independent tasks from one definition and commit.
Verify identical versions and test results, change a file in one and confirm the other
is unchanged, then reopen the first and confirm its edit is still there. Compare setup
time and the elapsed time of two simultaneous builds with running both on one Sprite.

## Proposed TUI flow

Keep the two choices. Show the saved Sprite name and the local daemon's connection state.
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

1. **Make the target explicit.** Show the saved name and connection state without waking
   a Sprite. Confirm that opening, canceling and choosing local issue no remote requests.
   After confirmation, show progress through connection and setup.
2. **Make project setup repeatable.** Use a user-approved project setup command and pinned
   tool versions. Match the repository by origin as well as folder name. Show the remote
   branch and commit before work begins. For independent edits, use a separate checkout per
   task or a separate Sprite. Let users review and run checkout commands. Use a pushed
   branch to hand work back. With multiple targets, scope environment file consent to
   the project and destination together. A second machine needs its own decision.
3. **Try two independent tasks.** Keep the task-to-machine assignment in the daemon.
   Use the existing machine registry and `CreateSession.machine` to route sessions. Test
   the same environment on two machines before introducing automatic placement.
4. **Expose actual capacity.** Extend the daemon's machine view additively with timestamped
   CPU quota, free memory, free disk, device availability and active jobs. Show unknown
   values as unknown. Sample while connected so listing a paused Sprite does not wake it.
   For GPU work, register a host with a verified GPU, runtime and sufficient
   free VRAM. Run the model or GPU process on that host. Moving a shell that calls a
   hosted AI service moves only the local work, such as builds and tests.
5. **Recommend before automating.** Once capacity data is available, rank suitable machines
   by project readiness, resource headroom and wake cost. Keep the final choice manual and
   local by default. Measure time to a usable shell and failed starts before adding scheduling.

Implementation entry points are [the TUI](src/app/sessions.rs), [Sprite setup](src/sprites.rs),
[the Sprite dialog](src/app/sprite.rs) and [the daemon's machine registry](crates/ptyd/src/machines/mod.rs).
