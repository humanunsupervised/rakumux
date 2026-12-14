//! One launch's selection of project settings. File contents stay in memory,
//! unlogged, until the user confirms and we build the private tar archive.

mod compose;
use super::{env_files, tasks, write_private, ENV_BYTES, ENV_FILE_BYTES};
pub(crate) use compose::Compose;
use session_core::model::MachineView;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The only persisted data is a list of relative paths and variable names.
type Selection = BTreeMap<PathBuf, BTreeSet<String>>;

#[derive(Clone)]
pub(crate) struct Project {
    pub files: Vec<File>,
    pub compose: Option<Compose>,
    pub warnings: Vec<String>,
    preferences: PathBuf,
}

#[derive(Clone)]
pub(crate) struct File {
    pub path: PathBuf,
    pub keys: Vec<Setting>,
    pub expanded: bool,
}

#[derive(Clone)]
pub(crate) struct Setting {
    pub name: String,
    pub selected: bool,
    value: String,
    replaced: bool,
}

fn database(name: &str) -> bool {
    matches!(name, "DATABASE_URL" | "POSTGRES_URL" | "REDIS_URL")
}

impl Setting {
    pub fn editable(&self) -> bool {
        database(&self.name)
    }

    /// Display only the service location. Never expose userinfo, query or fragments.
    pub fn endpoint(&self) -> Option<String> {
        let value = self.value.trim().trim_matches(['\'', '"']);
        self.editable().then(|| endpoint(value)).flatten()
    }

    pub(crate) fn loopback(&self) -> bool {
        self.endpoint()
            .and_then(|value| reqwest::Url::parse(&value).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_some_and(|host| {
                host.eq_ignore_ascii_case("localhost")
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
    }

    /// A replacement is used for this launch only. Keeping credentials from the old
    /// URL would send them to a different host.
    pub fn replace_url(&mut self, url: &str) -> Result<(), String> {
        if !self.editable() || url.len() > 4096 || endpoint(url).is_none() {
            return Err("Enter a complete PostgreSQL or Redis URL.".into());
        }
        self.value = url.to_string();
        self.replaced = true;
        self.selected = true;
        Ok(())
    }
}

fn endpoint(value: &str) -> Option<String> {
    if value.chars().any(|ch| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '\'' | '"' | '$' | '`' | '\\')
    }) {
        return None;
    }
    let url = reqwest::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "postgres" | "postgresql" | "redis" | "rediss") {
        return None;
    }
    let mut shown = format!("{}://{}", url.scheme(), url.host()?);
    if let Some(port) = url.port() {
        shown.push_str(&format!(":{port}"));
    }
    if let Some(db) = url.path().strip_prefix('/') {
        if db
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            shown.push_str(url.path());
        }
    }
    Some(shown)
}

/// Read a bounded regular file without following symbolic links or waiting on pipes.
fn read_file(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > ENV_FILE_BYTES {
        return None;
    }
    let mut text = String::new();
    file.take(ENV_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= ENV_FILE_BYTES).then_some(text)
}

/// Retain literal quoting, excluding any comments that may carry unrelated
/// credentials. No substitution, shell expansion or evaluation.
fn literal(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.contains('\0') {
        return None;
    }
    let Some(mark @ ('\'' | '"' | '`')) = value.chars().next() else {
        let comment = value
            .match_indices('#')
            .find(|(i, _)| *i == 0 || value[..*i].ends_with(char::is_whitespace));
        let value = comment.map_or(value, |(i, _)| value[..i].trim_end());
        return (!value.ends_with('\\')).then_some(value);
    };
    let mut chars = value.char_indices().skip(1);
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
            continue;
        }
        if ch == mark {
            let (quoted, tail) = value.split_at(index + 1);
            let tail = tail.trim();
            return (tail.is_empty() || tail.starts_with('#')).then_some(quoted);
        }
    }
    None
}

/// Only accept whole, unambiguous, single-line assignments. A continuation
/// inside a multiline secret must never become an unrelated selectable key.
fn assignments(text: &str) -> Option<Vec<Setting>> {
    let mut keys = Vec::new();
    let mut names = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line.split_once('=')?;
        let name = name.trim();
        let value = literal(value)?;
        if name.is_empty()
            || name.len() > 128
            || !names.insert(name)
            || !name
                .bytes()
                .enumerate()
                .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        {
            return None;
        }
        keys.push(Setting {
            name: name.to_string(),
            value: value.to_string(),
            selected: false,
            replaced: false,
        });
    }
    Some(keys)
}

fn excluded(path: &Path) -> bool {
    path.iter().any(|p| {
        p.to_string_lossy()
            .to_ascii_lowercase()
            .split(['.', '_', '-'])
            .any(|s| matches!(s, "production" | "prod" | "example" | "sample" | "template"))
    })
}

impl Project {
    /// Inspect this local checkout, restoring suggestions only for this exact
    /// source and destination. Consent is still required every time.
    pub fn scan(
        home: &Path,
        folder: &Path,
        origin: &str,
        machine: &MachineView,
        profile: &str,
    ) -> Self {
        let mut hash = Sha256::new();
        for item in [
            folder.as_os_str().as_encoded_bytes(),
            origin.as_bytes(),
            machine.id.as_str().as_bytes(),
            profile.as_bytes(),
            machine.url.as_bytes(),
        ] {
            hash.update(item);
            hash.update([0]);
        }
        let preferences = home
            .join("project-settings")
            .join(format!("{:x}.json", hash.finalize()));
        let remembered: Selection = std::fs::read(&preferences)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut warnings = Vec::new();
        let mut files = Vec::new();
        let mut total = 0;
        for path in env_files(folder) {
            if excluded(&path) {
                continue;
            }
            let Some(path_text) = path.to_str().filter(|s| !s.chars().any(char::is_control)) else {
                warnings.push("Skipped unsupported filename".into());
                continue;
            };
            let Some(mut keys) = read_file(&folder.join(&path)).and_then(|text| {
                total += text.len() as u64;
                if total > ENV_BYTES {
                    return None;
                }
                assignments(&text)
            }) else {
                warnings.push(format!("Skipped {path_text} · check syntax or size"));
                continue;
            };
            if keys.is_empty() {
                continue;
            }
            if let Some(names) = remembered.get(&path) {
                for key in &mut keys {
                    key.selected = names.contains(&key.name);
                }
            }
            files.push(File {
                path,
                keys,
                expanded: false,
            });
        }
        let compose = Compose::discover(folder, &mut warnings);
        Self {
            files,
            compose,
            warnings,
            preferences,
        }
    }

    pub fn remember(&self) -> Result<(), String> {
        let selected: Selection = self
            .files
            .iter()
            .map(|file| {
                (
                    file.path.clone(),
                    file.keys
                        .iter()
                        .filter(|k| k.selected && !k.replaced)
                        .map(|k| k.name.clone())
                        .collect(),
                )
            })
            .filter(|(_, names): &(PathBuf, BTreeSet<String>)| !names.is_empty())
            .collect();
        let bytes =
            serde_json::to_vec(&selected).map_err(|_| "Could not encode project choices")?;
        write_private(&self.preferences, &bytes)
            .map_err(|e| format!("Saving project choices failed ({e})"))
    }

    pub fn selected(&self) -> usize {
        self.files
            .iter()
            .flat_map(|f| &f.keys)
            .filter(|key| key.selected)
            .count()
    }

    pub fn compose_command(&self) -> Option<String> {
        self.compose.as_ref().and_then(Compose::command)
    }

    pub fn archive(&self) -> Result<Vec<u8>, String> {
        let mut tar = tar::Builder::new(Vec::new());
        let mut total = 0;
        for file in &self.files {
            let mut data = String::new();
            for key in file.keys.iter().filter(|k| k.selected) {
                data.push_str(&key.name);
                data.push('=');
                data.push_str(&key.value);
                data.push('\n');
            }
            if data.is_empty() {
                continue;
            }
            total += data.len() as u64;
            if total > ENV_BYTES {
                return Err("Selected settings exceed the transfer limit.".into());
            }
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o600);
            header.set_cksum();
            tar.append_data(&mut header, &file.path, data.as_bytes())
                .map_err(|e| format!("Packaging settings failed ({e})"))?;
        }
        tar.into_inner()
            .map_err(|e| format!("Packaging settings failed ({e})"))
    }
}

/// Bind the saved token to the machine the user reviewed. Check the remote
/// runtime without starting a service or accessing the repository.
pub(crate) fn check_target(
    home: &Path,
    machine: &MachineView,
    compose: bool,
) -> Result<(), String> {
    let (client, sprite) = tasks::checked_client(home, machine)?;
    if compose {
        let (code, _) = client.exec(
            &sprite,
            "docker compose version >/dev/null 2>&1 && docker info >/dev/null 2>&1",
        )?;
        if code != 0 {
            return Err(
                "Docker Compose is unavailable on the Sprite. Deselect startup or skip.".into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
