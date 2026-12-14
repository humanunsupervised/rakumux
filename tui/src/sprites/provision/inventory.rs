//! Inventory is read-only and explicitly requested. On the local machine we
//! only examine executable metadata and never run the programs on PATH.

use super::{numeric, Installed, Installer, Sprites, CATALOG};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Compare with this machine or the user's saved Sprite. A missing remote
/// connection never falls back to a scan of the initiating machine.
pub fn inventory(home: &Path, remote_sprite: bool) -> Result<Vec<Installed>, String> {
    if remote_sprite {
        let saved = crate::sprites::load(home);
        let (Some(token), Some(name)) = (saved.token, saved.sprite) else {
            return Err("Connect a Sprite first.".into());
        };
        return remote(&Sprites::new(&token)?, &name);
    }
    let path = std::env::var_os("PATH").ok_or("No PATH on this machine.")?;
    let dirs = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .collect::<Vec<_>>();
    // Optional metadata for Linux distributions using dpkg.
    let status = std::fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default();
    Ok(local(&dirs, &status))
}

fn local(dirs: &[PathBuf], status: &str) -> Vec<Installed> {
    let mut versions = HashMap::new();
    for block in status.split("\n\n") {
        let mut lines = block.lines();
        if let Some(package) = lines.next().and_then(|s| s.strip_prefix("Package: ")) {
            if let Some(v) = lines.find_map(|s| s.strip_prefix("Version: ")) {
                versions.insert(package, v.split(':').next_back().unwrap_or_default());
            }
        }
    }
    let mut found = Vec::new();
    for &(kind, name, exe, installer) in CATALOG {
        let Some(path) = dirs.iter().map(|dir| dir.join(exe)).find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }) else {
            continue;
        };
        let path = path.canonicalize().unwrap_or(path);
        let version = match installer {
            Installer::Apt(pkg) if path.starts_with("/usr/bin") => {
                versions.get(pkg).and_then(|v| number(v))
            }
            _ => None,
        }
        .or_else(|| version_in_path(&path, exe));
        found.push(Installed {
            kind,
            name: name.to_owned(),
            version,
        });
    }
    found
}

// Package metadata and paths only contribute a version, never arbitrary text.
fn number(text: &str) -> Option<String> {
    let value = text
        .trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?;
    numeric(value).then(|| value.to_owned())
}

fn version_in_path(path: &Path, exe: &str) -> Option<String> {
    // python3 -> python3.13, node under versions/node/v24.1.0/bin,
    // Homebrew Cellar/<formula>/<version>/bin and standalone Claude installs.
    let file = path.file_name()?.to_str()?;
    if exe == "python3" {
        if let Some(version) = file.strip_prefix("python").and_then(number) {
            return Some(version);
        }
    }
    if exe == "claude" && path.parent()?.ends_with("versions") {
        return number(file);
    }
    let bin = path.ancestors().find(|p| p.ends_with("bin"))?;
    let install = bin.parent()?;
    // A binary installed into a runtime's bin/ (e.g. npm alongside node)
    // doesn't share the runtime's version.
    let package = install.parent()?;
    if !(package.ends_with(exe) || package.parent()?.ends_with("Cellar")) {
        return None;
    }
    number(install.file_name()?.to_str()?).filter(|v| v.contains('.'))
}

// Sprites exec uses a login shell. Run outside the checkout and retain only
// system and tool-specific install locations, even if PATH contains "." or a
// project's node_modules. A runtime probe must never load a project startup file.
pub(super) const SETUP: &str = r#"cd / || exit 1
unset NODE_OPTIONS PYTHONPATH RUBYOPT
export RUSTUP_AUTO_INSTALL=0
IFS=: read -ra dirs <<< "$PATH"
PATH=""
for dir in "${dirs[@]}"; do
  case "$dir" in
    /usr/bin|/bin|/usr/local/bin|/.sprite/languages/*/bin|"$HOME"/.nvm/versions/node/*/bin|"$HOME"/.local/bin|"$HOME"/.cargo/bin|"$HOME"/.bun/bin|"$HOME"/.deno/bin|"$HOME"/.volta/bin)
      PATH="${PATH:+$PATH:}$dir";;
  esac
done
export PATH="${PATH:+$PATH:}/usr/local/bin:/usr/bin:/bin""#;

fn probe() -> String {
    let programs = CATALOG
        .iter()
        .map(|(_, _, exe, _)| *exe)
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"{SETUP}
printf '\n'
for p in {programs}; do
  path=$(type -P "$p") || continue
  [[ -f "$path" && -x "$path" ]] || continue
  v=""
  case "$p" in
    node|python3|rustc|ruby|bun|deno) v=$("$path" --version 2>/dev/null) || v="";;
    go) v=$("$path" version 2>/dev/null) || v="";;
  esac
  printf 'rkmx\t%s\t%s\n' "$p" "${{v%%$'\n'*}}"
done
echo rkmx-complete"#
    )
}

pub(super) fn remote(client: &Sprites, name: &str) -> Result<Vec<Installed>, String> {
    scan(|script| client.exec(name, script))
}

pub(super) fn scan(
    run: impl FnOnce(&str) -> Result<(i32, String), String>,
) -> Result<Vec<Installed>, String> {
    let (code, output) = run(&probe())?;
    if code != 0 {
        return Err(format!(
            "Could not check tools on the Sprite (exit {code})."
        ));
    }
    parse(&output)
}

fn parse(output: &str) -> Result<Vec<Installed>, String> {
    if !output.lines().any(|l| l == "rkmx-complete") {
        return Err("Incomplete Sprite inventory. Retry the scan.".into());
    }
    let mut items = Vec::new();
    for line in output.lines() {
        let Some((binary, value)) = line.strip_prefix("rkmx\t").and_then(|l| l.split_once('\t'))
        else {
            continue;
        };
        let Some(&(kind, name, _, _)) = CATALOG.iter().find(|(_, _, exe, _)| *exe == binary) else {
            continue;
        };
        let version = value
            .split_whitespace()
            .find_map(|word| number(word.strip_prefix("go").unwrap_or(word)));
        items.push(Installed {
            kind,
            name: name.to_owned(),
            version,
        });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_inventory_uses_metadata_only_and_recognizes_versioned_paths() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("versions/node/v24.1.2/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let file = bin.join("node");
        let marker = root.path().join("ran");
        std::fs::write(
            &file,
            format!("#!/bin/bash\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(bin.join("rg"), b"").unwrap();
        assert_eq!(version_in_path(&bin.join("npm"), "npm"), None);
        let items = local(&[bin], "");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "node");
        assert_eq!(items[0].version.as_deref(), Some("24.1.2"));
        assert!(!marker.exists());
    }
}
