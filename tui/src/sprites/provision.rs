//! Opt-in comparisons and reviewed changes to an already selected Sprite.
//! A profile is data. Only the catalog below contributes executable names and
//! package arguments to a remote command, never text from the YAML or the repo.

use super::Sprites;
use crate::profiles::Profile;

mod inventory;
pub use inventory::inventory;

/// Where a suggestion belongs in a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Agent,
    Runtime,
    Tool,
}

/// A discovered executable. Only report versions known from its installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub kind: Kind,
    pub name: String,
    pub version: Option<String>,
}

#[derive(Clone, Copy)]
enum Installer {
    Apt(&'static str),
    Npm(&'static str),
    Manual,
}

// Profile name, executable and package can all differ. Some tools are
// discoverable but have no standard Ubuntu package or require their own login.
type Entry = (Kind, &'static str, &'static str, Installer);
const CATALOG: &[Entry] = {
    use Installer::*;
    use Kind::*;
    &[
        (Agent, "claude", "claude", Npm("@anthropic-ai/claude-code")),
        (Agent, "codex", "codex", Npm("@openai/codex")),
        (Agent, "opencode", "opencode", Npm("@opencode/cli")),
        (Agent, "gemini", "gemini", Npm("@google/gemini-cli")),
        (Agent, "copilot", "copilot", Manual),
        (Agent, "cursor-agent", "cursor-agent", Manual),
        (Agent, "pi", "pi", Manual),
        (Agent, "amp", "amp", Manual),
        (Agent, "droid", "droid", Manual),
        (Agent, "kimi", "kimi", Manual),
        (Agent, "grok", "grok", Manual),
        (Agent, "antigravity", "agy", Manual),
        (Runtime, "node", "node", Apt("nodejs")),
        (Runtime, "python", "python3", Apt("python3")),
        (Runtime, "rust", "rustc", Apt("rustc")),
        (Runtime, "go", "go", Apt("golang-go")),
        (Runtime, "ruby", "ruby", Apt("ruby")),
        (Runtime, "bun", "bun", Manual),
        (Runtime, "deno", "deno", Manual),
        (Tool, "gh", "gh", Apt("gh")),
        (Tool, "ripgrep", "rg", Apt("ripgrep")),
        (Tool, "jq", "jq", Apt("jq")),
        (Tool, "ffmpeg", "ffmpeg", Apt("ffmpeg")),
        (Tool, "fzf", "fzf", Apt("fzf")),
        (Tool, "sqlite3", "sqlite3", Apt("sqlite3")),
        (Tool, "psql", "psql", Apt("postgresql-client")),
        (Tool, "redis-cli", "redis-cli", Apt("redis-tools")),
        (Tool, "curl", "curl", Apt("curl")),
        (Tool, "wget", "wget", Apt("wget")),
        (Tool, "make", "make", Apt("make")),
        (Tool, "cmake", "cmake", Apt("cmake")),
        (Tool, "gcc", "gcc", Apt("gcc")),
        (Tool, "clang", "clang", Apt("clang")),
        (Tool, "shellcheck", "shellcheck", Apt("shellcheck")),
        (Tool, "cargo", "cargo", Apt("cargo")),
        (Tool, "pip", "pip3", Apt("python3-pip")),
        (Tool, "poetry", "poetry", Apt("python3-poetry")),
        (Tool, "pipx", "pipx", Apt("pipx")),
        (Tool, "npm", "npm", Apt("npm")),
        (Tool, "pnpm", "pnpm", Npm("pnpm")),
        (Tool, "yarn", "yarn", Npm("yarn")),
        (Tool, "typescript", "tsc", Npm("typescript")),
        (Tool, "vercel", "vercel", Npm("vercel")),
        (Tool, "flyctl", "flyctl", Manual),
        (Tool, "uv", "uv", Manual),
        (Tool, "docker", "docker", Manual),
        (Tool, "kubectl", "kubectl", Manual),
    ]
};

/// Runtime version requests match whole components, e.g. 3.1 excludes 3.13.
fn numeric(s: &str) -> bool {
    s.len() <= 32
        && s.split('.').count() <= 3
        && s.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Check user entries before review. A custom name can be kept as a manual
/// requirement, but cannot introduce an installer or run an arbitrary probe.
pub fn validate(profile: &Profile) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for name in profile
        .agents
        .iter()
        .chain(&profile.tools)
        .chain(profile.runtimes.keys())
    {
        if name.len() > 64
            || !name.starts_with(|ch: char| ch.is_ascii_alphanumeric())
            || !name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"-_.+".contains(&ch))
        {
            return Err("Use a tool name such as ripgrep, without spaces or commands.".into());
        }
        if !seen.insert(name) {
            return Err(format!("{name} appears more than once."));
        }
    }
    for (name, version) in &profile.runtimes {
        if !numeric(version) && version != "present" && !(name == "rust" && version == "stable") {
            return Err(format!(
                "For {name}, use a version such as 3.13 or 'present'."
            ));
        }
    }
    Ok(())
}

/// A preview bound to the inspected Sprite. Changes are only made by `apply`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The selected Sprite, fixed when inspecting its inventory.
    pub sprite: String,
    /// The exact install commands for review in execution order.
    pub actions: Vec<String>,
    /// Manual steps and limits the user must consider before proceeding.
    pub notes: Vec<String>,
    // Keep executable operations separate from the labels shown in the TUI.
    installs: Vec<Install>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Install {
    command: String,
    names: Vec<&'static str>,
}

/// Read the target's inventory and list the exact changes to review.
pub fn plan(client: &Sprites, name: &str, profile: &Profile) -> Result<Plan, String> {
    validate(profile)?;
    let installed = inventory::remote(client, name)?;
    Ok(build_plan(name, profile, &installed))
}

fn build_plan(name: &str, profile: &Profile, installed: &[Installed]) -> Plan {
    let mut notes = Vec::new();
    let mut apt = Vec::new();
    let mut npm = Vec::new();
    let requests = profile
        .runtimes
        .keys()
        .map(|s| (Kind::Runtime, s))
        .chain(profile.tools.iter().map(|s| (Kind::Tool, s)))
        .chain(profile.agents.iter().map(|s| (Kind::Agent, s)));
    for (kind, requested) in requests {
        let version = profile
            .runtimes
            .get(requested)
            .map(String::as_str)
            .unwrap_or("present");
        if let Some(found) = installed
            .iter()
            .find(|i| i.kind == kind && &i.name == requested)
        {
            let actual = found.version.as_deref().unwrap_or("version unknown");
            if kind == Kind::Runtime && version == "present" && found.version.is_none() {
                notes.push(format!("Could not verify {requested}. Check it manually."));
            } else if version != "present"
                && actual != version
                && !actual.starts_with(&format!("{version}."))
            {
                notes.push(format!("{requested} ({actual}) · set {version} manually"));
            }
            continue;
        }
        let entry = CATALOG
            .iter()
            .find(|(k, key, _, _)| *k == kind && *key == requested);
        // Apt's default runtime may not satisfy an explicit version. Never
        // replace an existing runtime or silently install a different one.
        if version != "present" {
            notes.push(format!("Install {requested} {version} manually"));
            continue;
        }
        match entry {
            Some(&(_, tool, _, Installer::Apt(package))) => apt.push((tool, package)),
            Some(&(_, tool, _, Installer::Npm(package))) => npm.push((tool, package)),
            _ => notes.push(format!("Check or install {requested} manually")),
        }
    }
    let mut installs = Vec::new();
    let mut add = |prefix: &str, packages: &[(&'static str, &'static str)]| {
        if !packages.is_empty() {
            installs.push(Install {
                command: format!(
                    "{prefix} {}",
                    packages
                        .iter()
                        .map(|(_, p)| *p)
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
                names: packages.iter().map(|(n, _)| *n).collect(),
            });
        }
    };
    add(
        concat!(
            "/usr/bin/sudo -n /usr/bin/apt-get update && ",
            "/usr/bin/sudo -n /usr/bin/apt-get install -y --no-remove --no-install-recommends"
        ),
        &apt,
    );
    if installed.iter().any(|item| item.name == "npm") || apt.iter().any(|(_, p)| *p == "npm") {
        add("command npm install --global --no-fund --no-audit", &npm);
    } else if !npm.is_empty() {
        notes.push(format!(
            "Install npm first for {}",
            npm.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(compute) = &profile.compute {
        notes.push(format!(
            "{} CPUs · {} GiB requested. Fly controls capacity.",
            compute.cpus, compute.memory_gib
        ));
    }
    Plan {
        sprite: name.to_string(),
        actions: installs.iter().map(|i| i.command.clone()).collect(),
        notes,
        installs,
    }
}

/// Run only the installs in an approved plan, then verify the executables
/// on a fresh login. Never echo installer output, which can include secrets.
pub fn apply(client: &Sprites, plan: &Plan) -> Result<(), String> {
    execute(plan, |script| client.exec(&plan.sprite, script))
}

fn execute(
    plan: &Plan,
    mut run: impl FnMut(&str) -> Result<(i32, String), String>,
) -> Result<(), String> {
    for install in &plan.installs {
        let script = format!(
            "{}\n( {} ) >/dev/null 2>&1",
            inventory::SETUP,
            install.command
        );
        let (code, _) = run(&script)?;
        if code != 0 {
            return Err(format!(
                "Install failed for {} (exit {code}). Check the package manager on {} and retry.",
                install.names.join(", "),
                plan.sprite
            ));
        }
    }
    if !plan.installs.is_empty() {
        let installed = inventory::scan(run)?;
        for name in plan.installs.iter().flat_map(|install| &install.names) {
            if !installed
                .iter()
                .any(|i| i.name == *name && (i.kind != Kind::Runtime || i.version.is_some()))
            {
                return Err(format!(
                    "Could not verify {name} on {}. Check its PATH and retry.",
                    plan.sprite
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
