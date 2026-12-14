//! A profile's editable YAML is a draft. Only the separate, explicitly approved
//! snapshot is used for a new Sprite session.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::sprites::provision::{self, Installed, Kind};

/// User preferences. Compute is a request, not a statement of the target VM's capacity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Compute {
    pub cpus: u32,
    pub memory_gib: u32,
}

/// Declarative developer tools. Credentials and shell commands have no fields.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: u32,
    pub name: String,
    #[serde(default)]
    pub runtimes: BTreeMap<String, String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub compute: Option<Compute>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            schema: 1,
            name: "Default".into(),
            runtimes: BTreeMap::new(),
            agents: Vec::new(),
            tools: Vec::new(),
            compute: None,
        }
    }
}

/// Global revision, including switches between named profiles.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Approved {
    pub revision: u64,
    pub profile: Profile,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    #[serde(flatten)]
    approved: Approved,
    file: String,
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Reading {} failed. {e}", path.display())),
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let save = || -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(bytes)?;
        file.persist(path)?;
        Ok(())
    };
    save().map_err(|e| format!("Saving {} failed. {e}", path.display()))
}

fn snapshot(home: &Path) -> Result<Option<Snapshot>, String> {
    let Some(text) = read(&home.join("profiles/approved.json"))? else {
        return Ok(None);
    };
    let saved: Snapshot =
        serde_json::from_str(&text).map_err(|e| format!("Could not read approved profile. {e}"))?;
    check_name(&saved.file)?;
    saved.approved.profile.check()?;
    Ok(Some(saved))
}

/// The last profile the user approved, even with unsaved or invalid YAML edits.
pub fn approved(home: &Path) -> Result<Option<Approved>, String> {
    Ok(snapshot(home)?.map(|saved| saved.approved))
}

/// Remember the first-run dismissal without creating any profile.
pub fn skip(home: &Path) -> Result<(), String> {
    write(&home.join("profiles/skip-wizard"), b"")
}

pub(crate) fn offer(home: &Path) -> Result<bool, String> {
    Ok(approved(home)?.is_none() && !home.join("profiles/skip-wizard").exists())
}

fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty()
        || name.len() > 48
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err("Use a name of up to 48 letters, digits, spaces, - or _.".into());
    }
    Ok(())
}

impl Profile {
    pub(crate) fn parse(yaml: &str) -> Result<Self, String> {
        let profile: Self = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
        profile.check()?;
        Ok(profile)
    }

    fn check(&self) -> Result<(), String> {
        if self.schema != 1 {
            return Err("Only profile schema 1 is supported.".into());
        }
        check_name(&self.name)?;
        if self
            .compute
            .as_ref()
            .is_some_and(|c| c.cpus == 0 || c.memory_gib == 0)
        {
            return Err("cpus and memory_gib must be positive.".into());
        }
        provision::validate(self)
    }

    fn items(&self) -> BTreeSet<String> {
        let mut rows = BTreeSet::from([format!("Name    {}", self.name)]);
        if let Some(c) = &self.compute {
            rows.insert(format!(
                "Compute    {} CPU · {} GiB requested",
                c.cpus, c.memory_gib
            ));
        }
        rows.extend(
            self.runtimes
                .iter()
                .map(|(name, v)| format!("Runtime    {name} {v}")),
        );
        rows.extend(self.tools.iter().map(|name| format!("Tool    {name}")));
        rows.extend(self.agents.iter().map(|name| format!("Agent    {name}")));
        rows
    }

    /// Show exactly which previously approved settings will be replaced.
    pub(crate) fn review(&self, old: Option<&Approved>) -> Vec<String> {
        let previous = old.map(|a| a.profile.items()).unwrap_or_default();
        let new = self.items();
        previous
            .difference(&new)
            .map(|item| format!("− {item}"))
            .chain(new.difference(&previous).map(|item| format!("+ {item}")))
            .chain(new.intersection(&previous).map(|item| format!("  {item}")))
            .collect()
    }

    /// Re-scanning the same machine keeps a user's broad version request.
    pub(crate) fn matches(&self, item: &Installed) -> bool {
        if let Kind::Runtime = item.kind {
            return self.runtimes.get(&item.name).is_some_and(|wanted| {
                wanted == "present"
                    || item.version.as_ref().is_none_or(|actual| {
                        actual == wanted || actual.starts_with(&format!("{wanted}."))
                    })
            });
        }
        self.includes(item)
    }

    fn includes(&self, item: &Installed) -> bool {
        match item.kind {
            Kind::Tool => self.tools.contains(&item.name),
            Kind::Agent => self.agents.contains(&item.name),
            Kind::Runtime => self
                .runtimes
                .get(&item.name)
                .is_some_and(|v| item.version.as_ref().is_none_or(|new| new == v)),
        }
    }
}

/// Store the original text too so a review cannot overwrite changes made by
/// an external editor since the user opened this draft.
#[derive(Clone)]
pub(crate) struct Draft {
    pub home: PathBuf,
    pub file: String,
    pub text: String,
    pub active: Option<Approved>,
    original: Option<String>,
}

impl Draft {
    pub fn open(home: &Path, file: Option<&str>) -> Result<Self, String> {
        let saved = snapshot(home)?;
        let file = file
            .or_else(|| saved.as_ref().map(|v| v.file.as_str()))
            .unwrap_or("default");
        check_name(file)?;
        let original = read(&home.join("profiles").join(format!("{file}.yaml")))?;
        let text = match &original {
            Some(raw) => raw.clone(),
            None => match &saved {
                Some(s) if s.file == file => {
                    serde_yaml_ng::to_string(&s.approved.profile).map_err(|e| e.to_string())?
                }
                _ => {
                    let name = if file == "default" { "Default" } else { file };
                    format!("schema: 1\nname: \"{name}\"\nruntimes: {{}}\nagents: []\ntools: []\n# compute:\n#   cpus: 4\n#   memory_gib: 8\n")
                }
            },
        };
        Ok(Self {
            home: home.into(),
            file: file.into(),
            text,
            original,
            active: saved.map(|s| s.approved),
        })
    }

    pub fn exists(&self) -> bool {
        self.original.is_some()
    }

    pub fn files(&self) -> Result<Vec<String>, String> {
        let mut files = BTreeSet::from([self.file.clone()]);
        let dir = self.home.join("profiles");
        if dir.exists() {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let path = entry.map_err(|e| e.to_string())?.path();
                if path.extension().is_some_and(|v| v == "yaml") {
                    if let Some(stem) = path.file_stem().and_then(|v| v.to_str()) {
                        if check_name(stem).is_ok() {
                            files.insert(stem.into());
                        }
                    }
                }
            }
        }
        Ok(files.into_iter().collect())
    }

    pub fn save(&mut self) -> Result<(), String> {
        let path = self
            .home
            .join("profiles")
            .join(format!("{}.yaml", self.file));
        if read(&path)? != self.original {
            return Err("Draft changed on disk. Reopen it to review.".into());
        }
        if self.original.as_ref() == Some(&self.text) {
            return Ok(());
        }
        write(&path, self.text.as_bytes())?;
        self.original = Some(self.text.clone());
        Ok(())
    }

    pub fn next_revision(&self) -> u64 {
        self.active.as_ref().map_or(1, |a| a.revision + 1)
    }

    pub fn approve(&mut self) -> Result<Approved, String> {
        let profile = Profile::parse(&self.text)?;
        if approved(&self.home)? != self.active {
            return Err("Active profile changed. Reopen to review.".into());
        }
        self.save()?;
        let approved = Approved {
            revision: self.next_revision(),
            profile,
        };
        let snapshot = Snapshot {
            approved: approved.clone(),
            file: self.file.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&snapshot).map_err(|e| e.to_string())?;
        write(&self.home.join("profiles/approved.json"), &bytes)?;
        Ok(approved)
    }
}

/// Add suggestions to conventional block/flow YAML without reserializing the
/// user's file. Validate the semantic edit before replacing the text. Unusual
/// layouts can be edited in the YAML editor instead.
pub(crate) fn with_item(text: &str, item: &Installed) -> Result<String, String> {
    let mut expected = Profile::parse(text)?;
    if expected.includes(item) {
        return Ok(text.to_owned());
    }
    let name = &item.name;
    let (section, entry, replacement) = match item.kind {
        Kind::Tool => {
            expected.tools.push(name.clone());
            ("tools", name.clone(), false)
        }
        Kind::Agent => {
            expected.agents.push(name.clone());
            ("agents", name.clone(), false)
        }
        Kind::Runtime => {
            let version = item.version.as_deref().unwrap_or("present");
            let replaced = expected
                .runtimes
                .insert(name.clone(), version.into())
                .is_some();
            ("runtimes", format!("{name}: \"{version}\""), replaced)
        }
    };
    expected.check()?;
    let list = section != "runtimes";
    let prefix = if list { "- " } else { "" };
    let mut lines: Vec<_> = text.lines().map(String::from).collect();
    let header = format!("{section}:");
    let manual = "Use Edit YAML for this file's layout.";
    if let Some(index) = lines.iter().position(|s| s.starts_with(&header)) {
        let value = lines[index][header.len()..].trim_start();
        if value.starts_with(if list { '[' } else { '{' }) {
            let end = lines[index]
                .find(if list { ']' } else { '}' })
                .ok_or(manual)?;
            if replacement {
                let start = lines[index][..end]
                    .find(&format!("{name}:"))
                    .ok_or(manual)?;
                let next = lines[index][start..end]
                    .find(',')
                    .map_or(end, |n| start + n);
                lines[index].replace_range(start..next, &entry);
            } else {
                let separator = if value[1..].trim_start().starts_with([']', '}']) {
                    ""
                } else {
                    ", "
                };
                lines[index].insert_str(end, &format!("{separator}{entry}"));
            }
        } else {
            let mut end = index + 1;
            let mut indent = 2;
            let mut replace = None;
            for (i, line) in lines.iter().enumerate().skip(index + 1) {
                let content = line.trim_start();
                if content.is_empty() || content.starts_with('#') {
                    continue;
                }
                if content == line && !(list && content.starts_with("- ")) {
                    break;
                }
                indent = line.len() - content.len();
                if replacement && content.starts_with(&format!("{name}:")) {
                    replace = Some(i);
                }
                end = i + 1;
            }
            if replacement {
                let i = replace.ok_or(manual)?;
                let comment = lines[i]
                    .find('#')
                    .map(|n| format!(" {}", &lines[i][n..]))
                    .unwrap_or_default();
                lines[i] = format!("{}{entry}{comment}", " ".repeat(indent));
            } else {
                lines.insert(end, format!("{}{prefix}{entry}", " ".repeat(indent)));
            }
        }
    } else {
        lines.push(header);
        lines.push(format!("  {prefix}{entry}"));
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut result = lines.join(newline);
    if text.ends_with('\n') {
        result.push_str(newline);
    }
    if Profile::parse(&result).ok().as_ref() != Some(&expected) {
        return Err(manual.into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_comments_and_only_reviewed_values_change() {
        let example = include_str!("../examples/dev-machine-profile.yaml");
        let original = Profile::parse(example).unwrap();
        let tool = Installed {
            name: "ffmpeg".into(),
            kind: Kind::Tool,
            version: None,
        };
        let modified = with_item(example, &tool).unwrap();
        for comment in example.lines().filter(|line| line.starts_with('#')) {
            assert!(modified.contains(comment));
        }
        assert_eq!(with_item(&modified, &tool).unwrap(), modified);
        let node = Installed {
            name: "node".into(),
            kind: Kind::Runtime,
            version: Some("22".into()),
        };
        let changed = with_item(&modified, &node).unwrap();
        let review = Profile::parse(&changed).unwrap().review(Some(&Approved {
            revision: 1,
            profile: original,
        }));
        assert_eq!(
            &review[..3],
            [
                "− Runtime    node 24",
                "+ Runtime    node 22",
                "+ Tool    ffmpeg"
            ]
        );
        let flow = "schema: 1\nname: Test\ntools: [gh] # keep\n";
        assert!(with_item(flow, &tool)
            .unwrap()
            .contains("tools: [gh, ffmpeg] # keep"));
    }

    #[test]
    fn a_scan_respects_version_ranges_but_manual_edits_can_pin_versions() {
        let home = tempfile::tempdir().unwrap();
        let blank = Draft::open(home.path(), None).unwrap();
        let mut runtime = Installed {
            name: "node".into(),
            kind: Kind::Runtime,
            version: Some("24".into()),
        };
        let text = with_item(&blank.text, &runtime).unwrap();
        let profile = Profile::parse(&text).unwrap();
        runtime.version = Some("24.3".into());
        assert!(profile.matches(&runtime));
        let pin = with_item(&text, &runtime).unwrap();
        assert_eq!(Profile::parse(&pin).unwrap().runtimes["node"], "24.3");
        runtime.version = Some("240".into());
        assert!(!profile.matches(&runtime));
    }

    #[test]
    fn editing_a_file_never_approves_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let mut draft = Draft::open(dir, None).unwrap();
        draft.save().unwrap();
        assert!(offer(dir).unwrap());
        assert!(approved(dir).unwrap().is_none());
        let saved = draft.approve().unwrap();
        assert_eq!(saved.revision, 1);
        assert!(!offer(dir).unwrap());
        let file = dir.join("profiles/default.yaml");
        fs::write(&file, "schema: 1\nname: Second\n").unwrap();
        assert!(draft.approve().is_err());
        assert_eq!(approved(dir).unwrap(), Some(saved.clone()));
        let mut second = Draft::open(dir, None).unwrap();
        assert_eq!(second.approve().unwrap().revision, 2);
        fs::write(file, "schema: 1\nname: Invalid\nunknown: field\n").unwrap();
        assert!(Draft::open(dir, None).unwrap().approve().is_err());
        assert_eq!(approved(dir).unwrap().unwrap().profile.name, "Second");
        let mut other = Draft::open(dir, Some("Build")).unwrap();
        other.approve().unwrap();
        assert_eq!(Draft::open(dir, None).unwrap().file, "Build");
        assert_eq!(other.files().unwrap(), ["Build", "default"]);
        assert!(Draft::open(dir, Some("../outside")).is_err());
    }
}
