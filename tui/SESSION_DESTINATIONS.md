# Choosing where a Rakumux session runs

## What works today

In the TUI, press `n` or choose **+ New session**. The default is the machine running the
TUI, even when a remote session is selected. With connected peers, the picker shows the
local hostname marked **(local)** and each peer by name. Choose with **↑** or **↓** and
press **Enter**, or click a row. **Esc** cancels. The choice applies to one launch.

On a connected peer, Rakumux opens the peer's own login shell. If a directory with the
same name as your current local folder exists directly under the peer's home directory,
the shell starts there. Otherwise it starts in the peer's home directory. Local environment
variables, files and workspace assignments stay on the local host.

`N` and the cloud shortcut open the picker with **Sprite** selected.

| | This machine | Sprite |
|---|---|---|
| Terminal owner | The local user's daemon | The Sprite user's own daemon |
| Working directory | Current folder or selected worktree | The Sprite's checkout under its home, or its home when the checkout is missing |
| Files | Local files, including uncommitted changes | Independent persistent files. No automatic sync of edits, branches or worktrees |
| Tools and sign-ins | Local shell environment | Installed and authenticated on the Sprite |
| Compute | Local CPU, RAM and available devices | Resources available inside the remote VM |

### First launch and reuse

The TUI takes the normal session creation path after confirmation. Choosing Sprite offers the first-run wizard or the active profile’s destinations. If setup is needed, Rakumux offers to use a Sprites token, installs Rakumux
and starts its daemon and API there. The local daemon connects to the remote API over the
authenticated `/v1/daemon` WebSocket. It forwards input, output and session actions, and lists the
session under the local folder. The remote daemon owns the actual PTY and session state.
When enrolled, the remote status service handles cloud feed and replies independently.

When a repository has an origin and needs a checkout, Rakumux types a clone command for
review. You run it. GitHub access and agent sign-in belong to the remote environment. The
[remote session](crates/ptyd/src/machines/mod.rs) uses the Sprite's own environment.

### Try it in 0.1.119

1. Press `N` then **Enter**. Choose **Create a dev machine profile**. Pick **This machine**,
   the configured Sprite, or **Start blank**. **Space** selects individual suggestions.
   You can skip the wizard and return through **Settings → Dev machine profiles**.
2. Press `a` to add a tool, agent or runtime. Press `e` to edit the
   [YAML](examples/dev-machine-profile.yaml) and **Ctrl-S** to save the draft. External edits
   to `~/.rakumux/profiles/default.yaml` are drafts too. Reopen the editor to review them.
   Press **Enter** to review and `y` to approve. The last approved revision lives in
   `profiles/approved.json`. One profile is active across folders on this machine.
   Use `c` to compare again or `p` to manage named profiles. Keep credentials out of YAML.
3. Choose your saved Sprite, **New task Sprite**, or a previous task. Creating a fresh task
   uses a separate Fly machine and disk, with its own connection record in
   `~/.rakumux/task-sprites/<name>/`. Fly charges may apply. The token confirmation starts
   setup. Review the actual apt and npm commands before pressing `y` to install. Press `n` to
   skip installation. Unsupported changes and mismatched versions need manual setup.
   The provider controls capacity. CPU and memory requests are advisory. GPU allocation
   and automatic environment image builds are outside this release.
4. In folders with a known repository origin, review settings. Use **→** to expand a file,
   **Space** to select keys or Compose services, `e` to replace a PostgreSQL or Redis URL for
   this launch, and `r` to remember selected key names for this checkout, profile and machine.
   **Enter** reviews the selection, `y` confirms and `n` skips. Confirm every transfer, even
   when an older version saved a folder-wide approval. The scan covers simple single-line
   assignments in `.env`, `.env.*` and `*.env` including `config.env`. It excludes common
   production and template filenames. Review which credentials are appropriate for development.
5. Run the suggested shell command after reading it. A matching existing checkout can receive
   the setup command after you update your local daemon. The daemon checks the checkout origin.
   Selected values travel via the Fly API to a unique private archive in `~/.rakumux/env/`
   on the Sprite. Extraction keeps existing files and removes the archive. If you leave the
   command unrun or cloning fails, remove the staged archive yourself. Other sessions under
   the same remote user can read these files. Compose requires working Docker on the Sprite.
   Check the remote Compose file before running it. No data or local ports are forwarded.
6. Save your results outside the Sprite. Idle connections are released so Fly can put it to
   sleep. A manually closed final session can offer removal. You can also open **Settings →
   Task Sprites**, choose a task, press `d`, then **Shift-D** to destroy it after saving
   your work. Escape keeps the machine. Removal checks the provider ID and open sessions.
   Unreachable machines are retained. Closing a TUI, agent completion and idle time never
   authorize permanent deletion. The [disconnect command](src/sprites.rs) for a saved
   Sprite only removes its connection.

## Longer-term design

The following sections describe the broader design and future work. The steps above
document the shipped behavior, including the limits on sharing, sizing and disposal.

### Dev machine profiles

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

### The user approves every revision

**Only an explicit user approval can change the active profile.** A machine scan,
an agent suggestion, an editor save or an incoming sync can never activate a change.
The first revision follows the same rule. A user can create a blank profile and
maintain it entirely by hand without enabling inventory.

Use one editable YAML file per profile, for example
`~/.rakumux/profiles/default.yaml`. See the [example profile](examples/dev-machine-profile.yaml).
The file describes the desired tools and settings. The daemon keeps the last approved
snapshot and its exact package versions separately. `schema` describes the file format.
Rakumux assigns revision numbers, so users never need to edit them.

In **Settings → Dev machine profiles → Default**, offer three ways to prepare a draft.

| Action | Effect |
|---|---|
| **Edit YAML** | Open the file in the user's editor. Direct edits outside Rakumux work too. |
| **Add manually** | Enter a tool, version or setting, including one absent from every connected machine. |
| **Compare with machine** | Choose this computer, an enrolled machine or a saved task inventory. Select individual suggestions to include in the draft. |

All three paths share one draft and one review. Preserve hand-written comments and
unrelated edits. Report invalid YAML or unsupported fields with their locations.
Leave the active revision usable while a draft is invalid, incomplete or awaiting review.

### Compare with a machine

Compare an opted-in, read-only inventory against the profile to find useful tools,
including ones already installed before the first scan. Use the previous inventory
of that same machine to highlight recent changes. Prefer explicitly installed tools
over their dependencies. Never collect shell commands, environment values or credentials.

```text
  Default v12                       Compare with ubuntu-dev

  [x] Add       ffmpeg              Recently installed
  [ ] Add       poetry              Already on ubuntu-dev
  [ ] Change    Node 22 → 24        Version differs

  [Space] Select    [Enter] Add to draft    [Esc] Cancel
```

Start with every suggestion unchecked. The example shows one user selection.
An absent package never implies removal. Ignore a suggestion on that machine or
leave it for later. A retiring task Sprite may leave its opt-in inventory for review
after deletion. Suggestions stay separate from the YAML until the user selects them.

### Review and activate

1. Show the full diff against the active revision, including manual additions,
   removals, changed versions and compute settings. Resolve exact versions for each
   supported platform before review. Reuse existing pins unless the user requests a
   change. Show incompatible requirements such as Xcode on Linux.
2. **Approve v13 for new tasks** authorizes the reviewed changes. **Save draft**
   defers the decision. **Discard draft** leaves v12 active. A newer revision from
   another machine is available for review and never replaces local edits silently.
3. Build and verify the clean template for the approved revision before using it for
   new tasks. If verification fails, keep v12 active. Exclude credentials, machine
   identity, sessions and task edits from the template. Keep the previous working
   revision available for a user-approved rollback.
4. Existing tasks keep their recorded revision. Updating tools on the Mac or Ubuntu
   server and granting project access each need a separate user decision.

The daemon owns local inventory and placement. A later account sync can distribute
approved revisions between machines. Keep private hosted implementation in Rakumux
Cloud. Record each task's profile revision and requested source commit separately.
A user reviews and runs checkout commands. Each worker gets its own daemon, machine
identity and individually authorized runtime credentials.

## Project configuration and resource access

Give each project named environments such as **Development** and **Test**. The
dev machine profile selects a default environment. The environment records required
files, key names, service dependencies and where to obtain them. Store approvals
outside the repository under the user's control. A repository may request access,
but a change to a project file cannot grant it.

| Resource | Default on a fresh Sprite | Optional access |
|---|---|---|
| Tools and agents | Install from the approved profile | Select a compatible profile revision |
| Source files | Independent checkout at the requested revision | Review any transfer of local changes separately |
| App settings | Generate from approved development settings | Select a file or individual keys from a named source |
| Credentials | No inherited secrets, shell environment, keychain or agent sign-ins | A scoped connector, short-lived grant or explicitly selected secret |
| PostgreSQL, Redis and other services | Show the project's connection URL and any matching Compose service | Choose an approved endpoint or tunnel to a specific host and port |
| Home directory, private network, local CPU and GPU | No shared mounts, routes or devices | Place work on a suitable machine or explicitly authorize one service |

### Review and reuse

1. On an opted-in source machine, discover project-relative `.env`, `.env.*` and
   `*.env` files, including `config.env`, within the existing traversal limits.
   Let the user add other paths explicitly. Read key names locally as data without
   executing shell code. Templates can suggest required names. A file's presence
   never authorizes transfer. Leave production settings out of development.
2. Show the project, source machine, environment, target, relative paths and key names.
   Offer **Use once**, **Remember selection** and **Skip**. Default to no copy.
   Record the exact selection for that source, project, environment and destination.
   The user can explicitly authorize future Rakumux-managed task Sprites for this
   project and environment in one Fly organization. Check each new worker's identity
   and assignment. Other machines need separate approval. Reconfirm legacy folder-wide
   choices before using the new flow.
3. Compare later discoveries with that selection. Show new paths or keys unchecked,
   and flag changes to the source, destination or service access. Keep changes on the
   Sprite local unless reviewed. An approved secret reference can resolve its current
   version on the next launch. Require renewed review for changed file copies. Never
   silently overwrite a running task's files or choose between conflicting Mac and
   Ubuntu values by timestamp.

Example review after a developer adds a key on the Ubuntu server

```text
  rakumux · Development                 New task Sprite
  Source   ubuntu-dev                   Default v13

  api/config.env
    ✓ LOG_LEVEL                         Project setting
    ✓ DATABASE_URL                      postgresql://db:5432/rakumux_dev
    + MAPS_API_KEY                      New · excluded
  web/.env.production                   Excluded

  [Enter] Use approved settings    [Space] Select    [Esc] Back
```

### Show the connection the app will use

Start with the project's existing `DATABASE_URL` and `compose.yaml`. Keep container
definitions in Compose and database setup in the project's scripts. The profile needs
no database modes or duplicate service definitions. The URL tells the application
where to connect. The image reference tells the container runtime what to start.

For an app running alongside a service named `db` on the same Compose network, the
review could show the following. The URL preview omits credentials and query parameters.

```text
  api/config.env
  DATABASE_URL    postgresql://db:5432/rakumux_dev
  Start           compose.yaml → db
  Image           docker.io/library/postgres:17

  [Enter] Review startup    [E] Edit URL
```

For an app running directly on the Sprite, show the actual published host port,
for example `postgresql://127.0.0.1:5433/rakumux_dev` if Compose maps host port 5433
to container port 5432. See [Compose networking](https://docs.docker.com/compose/how-tos/networking/).
Offer startup only when the worker supports the project's container runtime. If the
project has no Compose file, allow a URL alone. A URL never implies permission to
start a service, copy data or run a migration.

For an existing Ubuntu database, show the reachable endpoint instead. For example,
`postgresql://ubuntu-dev:5432/rakumux_dev` requires the worker to resolve and reach
`ubuntu-dev`. Show no container startup for that connection. If a tunnel is needed,
show both the local URL the app will use and the actual host and port at the other end.
Changing the endpoint clears any proposed startup steps for the previous target.
Keep credentials in the project's approved secret sources.

### Start an agent

The initiating daemon resolves the selected sources after verifying the destination
and checkout. A Mac can initiate a task using approved settings from an enrolled Ubuntu
server. The source daemon enforces the grant. The worker cannot browse the source's
filesystem. When a required source is offline, offer another approved source or a setup
shell without secrets. A secret manager or an always-on server can serve launches
while the laptop is closed. There is no implicit fallback to production.

Prefer an authorized service call over handing the worker a long-lived API key.
[Fly Connectors](https://docs.fly.io/sprites/concepts/connectors) are one option for
compatible HTTP clients. Limit each grant to the operations the task needs. For example,
an agent reading a repository can have read access while publishing requires a separate
decision. Confirm provider and client support before making a connector a dependency.

When the application requires a file, send only the approved values from the source
to the authenticated worker over an encrypted channel after setup. Generate the
expected path, such as `api/config.env`, from a private runtime file with restricted
permissions. Prefer memory-backed storage where supported. A same-user agent can read
any value exposed this way. Never include values in the profile, shared image, terminal
prefill, logs, analytics or exported results. Avoid a persistent staging archive.
See [OWASP guidance on secret delivery](https://cheatsheetseries.owasp.org/cheatsheets/Secrets_Management_Cheat_Sheet.html).

Flag a source machine's `localhost` URL during review. It points to the application's
own host or container on the worker. Require explicit approval for a tunnel to the
source machine, which must stay online. Limit access to the selected service.

When the task ends, revoke grants, close tunnels and remove generated secret files before
retaining a disk for recovery. Reauthorize on resume. Removing files cannot revoke a
copied static key. Rotate such keys at the provider when access must end.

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
4. At expiry, check that the task is still finished, revoke machine enrollment, remove
   the managed Sprite and confirm deletion before clearing its machine association.
   Retain the task record separately so history remains useful. If removal fails,
   show it as pending and retry. Do not wake sleeping workers just to list them.

Fly's [Sprites 2 beta](https://docs.fly.io/sprites/sprites-2/overview) supports forks
of a disk checkpoint and custom images. Use a durable fork for interactive tasks so
sleep preserves edits. Fly's ephemeral disks reset on cold start and only suit jobs
that can restart from scratch. Sleeping can still incur storage charges. The beta
requires a separate opt-in organization and uses a different API.

### First end-to-end trial

Start from v12. Add a tool by hand, compare against Ubuntu and select just one
suggestion. Save and reopen the draft. Verify new tasks still use v12 and the
unselected suggestion stays out of the YAML. Check invalid edits, cancellation and
a failed build. Only approval followed by successful verification should put v13
on a new worker. Confirm a running v12 task stays on v12.

Start two tasks from the same profile and commit. Verify matching tools, independent
files and parallel builds. Close one client while its job runs. End one of two sessions
on the same task and verify that the other still works. Exercise a failed export,
resume during recovery, then complete the handoff and test automatic removal. Verify
the saved results, history and package suggestions after removal. Confirm the other
task and an existing registered Sprite remain untouched.

Use synthetic credentials to test configuration. Add a key to `config.env` and a new
`.env.production` after approval. Verify neither addition is delivered, the correct
development database is reached, and a second project with the same folder name receives
nothing. Test an offline source and verify cleanup before recovery and reauthorization.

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
   branch to hand work back. Implement the configuration review and resource grants
   before enabling unattended provisioning.
4. **Try two independent tasks.** Keep the task-to-machine assignment in the daemon.
   Use the existing machine registry and `CreateSession.machine` to route sessions. Test
   the same environment on two machines before introducing automatic placement.
5. **Automate cleanup.** Prove handoff, sleep, recovery and removal with managed
   workers before enabling automatic deletion. Preserve existing registered machines
   and external databases.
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
