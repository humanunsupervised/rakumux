//! Profile editing for Settings and the first Sprite launch. A scan only
//! suggests edits. The review screen is the sole path to activation.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use session_core::model::ScopeRoot;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::runtime::AppEvent;
use super::types::{AppMode, SpriteDialog, SpriteState};
use super::{App, TextInput};
use crate::profiles::{self, Draft, Profile};
use crate::sprites::{
    self,
    provision::{self, Installed, Kind},
};

#[derive(Clone)]
pub(crate) enum Page {
    Invite,
    Source,
    Scanning(u64),
    Suggestions(Vec<(Installed, bool)>),
    Customize,
    Add(TextInput),
    Edit(TextInput),
    Review(Vec<String>),
    Files(Vec<String>),
    New(TextInput),
}

#[derive(Clone)]
pub struct Wizard {
    pub(crate) draft: Draft,
    pub(crate) page: Page,
    pub(crate) row: usize,
    pub(crate) error: Option<String>,
    pub(crate) sprite: Option<String>,
    launch: bool,
    initial: bool,
}

impl std::fmt::Debug for Wizard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wizard").finish_non_exhaustive()
    }
}

enum Action {
    Stay,
    Back,
    Close(String),
    Launch,
    Scan(u64, bool),
}

impl Wizard {
    fn open(home: &Path, launch: bool) -> Result<Self, String> {
        let draft = Draft::open(home, None)?;
        let initial = !draft.exists() && draft.active.is_none();
        let page = if launch {
            Page::Invite
        } else if initial {
            Page::Source
        } else {
            Page::Customize
        };
        Ok(Self {
            draft,
            launch,
            initial,
            page,
            row: 0,
            error: None,
            sprite: sprites::load(home).sprite,
        })
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        self.row = 0;
        self.error = None;
    }

    pub(crate) fn blank_option(&self) -> bool {
        self.initial && !self.draft.exists()
    }

    /// Bracketed paste edits text only. It cannot select an action.
    pub fn paste(&mut self, text: &str) {
        if let Page::Edit(input) | Page::Add(input) | Page::New(input) = &mut self.page {
            input.insert_str(text);
            self.error = None;
        }
    }

    fn select(&mut self, code: KeyCode, count: usize) {
        let last = count.saturating_sub(1);
        self.row = match code {
            KeyCode::Up | KeyCode::Char('k') => self.row.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => (self.row + 1).min(last),
            KeyCode::PageUp => self.row.saturating_sub(8),
            KeyCode::PageDown => (self.row + 8).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => self.row,
        };
    }

    fn scan_result(&mut self, id: u64, result: Result<Vec<Installed>, String>) {
        if !matches!(self.page, Page::Scanning(waiting) if id == waiting) {
            return;
        }
        self.show(Page::Source);
        let additions = result.and_then(|items| {
            let current = Profile::parse(&self.draft.text)?;
            Ok(items
                .into_iter()
                .filter(|item| !current.matches(item))
                .map(|item| (item, false))
                .collect::<Vec<_>>())
        });
        match additions {
            Ok(rows) if !rows.is_empty() => self.show(Page::Suggestions(rows)),
            Ok(_) => {
                self.initial = false;
                self.show(Page::Customize);
                self.error = Some("No new tools or versions found.".into());
            }
            Err(message) => self.error = Some(message),
        }
    }

    fn back(&mut self) -> Result<Action, String> {
        let page = match self.page {
            Page::Invite => return Ok(Action::Back),
            Page::Scanning(_) | Page::Suggestions(_) => Page::Source,
            Page::Source if !self.blank_option() => Page::Customize,
            Page::Source | Page::Customize if self.launch => Page::Invite,
            Page::Source | Page::Customize => return Ok(Action::Back),
            Page::New(_) => Page::Files(self.draft.files()?),
            Page::Files(_) if self.blank_option() => Page::Source,
            _ => Page::Customize,
        };
        self.show(page);
        Ok(Action::Stay)
    }

    fn key(&mut self, key: KeyEvent, columns: usize) -> Result<Action, String> {
        use KeyCode::*;
        self.error = None;
        if key.code == Esc {
            return self.back();
        }
        let code = key.code;
        match &mut self.page {
            Page::Invite => match code {
                Enter if self.row == 1 => {
                    profiles::skip(&self.draft.home)?;
                    return Ok(Action::Launch);
                }
                Enter => self.show(if self.blank_option() {
                    Page::Source
                } else {
                    Page::Customize
                }),
                _ => self.select(code, 2),
            },
            Page::Source => {
                let machines = 1 + usize::from(self.sprite.is_some());
                match code {
                    Char('p') if self.blank_option() => self.show(Page::Files(self.draft.files()?)),
                    Enter if self.row == machines => {
                        self.initial = false;
                        self.show(Page::Customize);
                    }
                    Enter => {
                        static NEXT: AtomicU64 = AtomicU64::new(0);
                        let id = NEXT.fetch_add(1, Ordering::Relaxed);
                        let remote = self.row == 1;
                        self.show(Page::Scanning(id));
                        return Ok(Action::Scan(id, remote));
                    }
                    _ => self.select(code, machines + usize::from(self.blank_option())),
                }
            }
            Page::Scanning(_) => {}
            Page::Suggestions(rows) => {
                let n = rows.len();
                match code {
                    Char(' ') => {
                        let chosen = &mut rows[self.row].1;
                        *chosen = !*chosen;
                    }
                    Enter => {
                        let mut text = self.draft.text.clone();
                        for (item, selected) in rows.iter() {
                            if *selected {
                                text = profiles::with_item(&text, item)?;
                            }
                        }
                        self.draft.text = text;
                        self.initial = false;
                        self.show(Page::Customize);
                    }
                    _ => self.select(code, n),
                }
            }
            Page::Customize => match code {
                Enter => {
                    let profile = Profile::parse(&self.draft.text)?;
                    if self
                        .draft
                        .active
                        .as_ref()
                        .is_some_and(|a| a.profile == profile)
                    {
                        return Err("Already approved. Edit YAML or compare with a machine.".into());
                    }
                    self.show(Page::Review(profile.review(self.draft.active.as_ref())));
                }
                Char('c') => {
                    Profile::parse(&self.draft.text)?;
                    self.show(Page::Source);
                }
                Char('a') => self.show(Page::Add(TextInput::default())),
                Char('e') => {
                    let mut input = TextInput::multiline();
                    input.set(self.draft.text.clone());
                    self.show(Page::Edit(input));
                }
                Char('p') => {
                    self.draft.save()?;
                    self.show(Page::Files(self.draft.files()?));
                }
                Char('s') => {
                    self.draft.save()?;
                    return Ok(Action::Close(format!(
                        "Saved profiles/{}.yaml as a draft.",
                        self.draft.file
                    )));
                }
                _ => self.select(code, self.draft.text.lines().count()),
            },
            Page::Add(input) => match code {
                Enter => {
                    let words: Vec<_> = input.value().split_whitespace().collect();
                    let (kind, name, version) = match &words[..] {
                        ["tool", name] | [name] => (Kind::Tool, *name, None),
                        ["agent", name] => (Kind::Agent, *name, None),
                        ["runtime", name, version] => {
                            (Kind::Runtime, *name, Some(version.to_string()))
                        }
                        _ => return Err("Use tool gh, agent codex or runtime node 24.".into()),
                    };
                    let item = Installed {
                        kind,
                        name: name.to_string(),
                        version,
                    };
                    let edited = profiles::with_item(&self.draft.text, &item)?;
                    if edited == self.draft.text {
                        return Err("Already in your draft.".into());
                    }
                    self.draft.text = edited;
                    self.show(Page::Customize);
                }
                _ => {
                    input.handle_key(&key);
                }
            },
            Page::Edit(input) => match code {
                Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.draft.text = input.value().into();
                    self.draft.save()?;
                    self.show(Page::Customize);
                }
                Enter => input.newline(),
                Tab => input.insert_str("  "),
                Up | Down => {
                    input.move_rows(if code == Up { -1 } else { 1 }, columns);
                }
                _ => {
                    input.handle_key(&key);
                }
            },
            Page::Review(lines) => {
                let count = lines.len();
                match code {
                    Char('y') if key.modifiers.is_empty() => {
                        let saved = self.draft.approve()?;
                        return Ok(if self.launch {
                            Action::Launch
                        } else {
                            Action::Close(format!(
                                "Approved {} v{}.",
                                saved.profile.name, saved.revision
                            ))
                        });
                    }
                    Char('s') => {
                        self.draft.save()?;
                        return Ok(Action::Close("Saved profile draft.".into()));
                    }
                    _ => self.select(code, count),
                }
            }
            Page::Files(files) => {
                let count = files.len();
                match code {
                    Enter if self.row == count => self.show(Page::New(TextInput::default())),
                    Enter => {
                        self.draft = Draft::open(&self.draft.home, Some(&files[self.row]))?;
                        self.initial = false;
                        self.show(Page::Customize);
                    }
                    _ => self.select(code, count + 1),
                }
            }
            Page::New(input) => match code {
                Enter => {
                    let draft = Draft::open(&self.draft.home, Some(input.value().trim()))?;
                    if draft.exists() {
                        return Err("Profile file already exists.".into());
                    }
                    self.draft = draft;
                    self.initial = false;
                    self.show(Page::Customize);
                }
                _ => {
                    input.handle_key(&key);
                }
            },
        }
        Ok(Action::Stay)
    }
}

impl App {
    fn show_profile(&mut self, folder: ScopeRoot, launch: bool) -> Result<(), String> {
        let home = self.rakumux_home().ok_or("Missing Rakumux home.")?;
        let wizard = Wizard::open(&home, launch)?;
        self.mode = AppMode::Sprite(SpriteDialog {
            folder,
            state: SpriteState::Profile(Box::new(wizard)),
        });
        Ok(())
    }

    /// The picker invokes this once. Continuations after setup bypass the invitation.
    pub fn offer_profile(&mut self, folder: ScopeRoot) -> bool {
        let Some(home) = self.rakumux_home() else {
            return false;
        };
        match profiles::offer(&home) {
            Ok(false) => return false,
            Ok(true) => {
                if let Err(e) = self.show_profile(folder, true) {
                    self.set_status(e);
                }
            }
            Err(e) => self.set_status(e),
        }
        true
    }

    /// Settings opens the editor without starting a session.
    pub fn manage_profiles(&mut self) {
        if let Err(e) = self.show_profile(self.current_folder(), false) {
            self.set_status(e);
        }
    }

    pub fn profile_key(&mut self, key: KeyEvent) {
        let columns = crate::components::profiles::columns(self.area);
        let AppMode::Sprite(SpriteDialog {
            folder,
            state: SpriteState::Profile(wizard),
        }) = &mut self.mode
        else {
            return;
        };
        let action = match wizard.key(key, columns) {
            Ok(a) => a,
            Err(message) => {
                wizard.error = Some(message);
                return;
            }
        };
        let folder = folder.clone();
        match action {
            Action::Stay => {}
            Action::Scan(id, remote) => {
                let home = wizard.draft.home.clone();
                self.exec
                    .job(move || AppEvent::ProfileScan(id, provision::inventory(&home, remote)));
            }
            Action::Back if wizard.launch => self.open_sprite_picker(),
            Action::Back => self.mode = AppMode::Normal,
            Action::Close(message) => {
                if wizard.launch {
                    self.open_sprite_picker();
                } else {
                    self.mode = AppMode::Normal;
                }
                self.set_status(message);
            }
            Action::Launch => {
                self.mode = AppMode::Normal;
                if let Some(api) = self.connection.api() {
                    self.open_new_sprite_session(folder, api);
                } else {
                    self.set_status("Not connected to the daemon.");
                }
            }
        }
    }

    pub(super) fn on_profile_scan(&mut self, id: u64, result: Result<Vec<Installed>, String>) {
        if let AppMode::Sprite(SpriteDialog {
            state: SpriteState::Profile(wizard),
            ..
        }) = &mut self.mode
        {
            wizard.scan_result(id, result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::harness;
    use ratatui::{backend::TestBackend, Terminal};
    use KeyCode::*;

    fn screen(wizard: &Wizard, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
        terminal
            .draw(|f| crate::components::profiles::draw(f, f.size(), wizard))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn the_first_scan_is_optional_and_nothing_is_selected_or_saved() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let mut wizard = Wizard::open(dir, true).unwrap();
        let press = |w: &mut Wizard, k| w.key(KeyEvent::new(k, KeyModifiers::NONE), 70).unwrap();
        assert!(screen(&wizard, 80).contains("› Create a dev machine profile"));
        press(&mut wizard, Enter);
        assert!(screen(&wizard, 40).contains("Start blank"));
        let Action::Scan(id, false) = press(&mut wizard, Enter) else {
            panic!("expected local scan")
        };
        wizard.scan_result(id + 1, Err("stale".into()));
        assert!(matches!(wizard.page, Page::Scanning(_)));
        wizard.scan_result(
            id,
            Ok(vec![
                Installed {
                    kind: Kind::Tool,
                    name: "gh".into(),
                    version: None,
                },
                Installed {
                    kind: Kind::Agent,
                    name: "codex".into(),
                    version: None,
                },
            ]),
        );
        assert_eq!(screen(&wizard, 40).matches("[ ]").count(), 2);
        press(&mut wizard, End);
        press(&mut wizard, Char(' '));
        press(&mut wizard, Enter);
        let draft = Profile::parse(&wizard.draft.text).unwrap();
        assert!(draft.tools.is_empty());
        assert_eq!(draft.agents, ["codex"]);
        press(&mut wizard, Enter);
        assert!(screen(&wizard, 40).contains("[y] Approve v1"));
        wizard.paste("y");
        press(&mut wizard, Enter);
        assert!(!dir.join("profiles").exists());
        assert!(matches!(press(&mut wizard, Char('y')), Action::Launch));
        assert_eq!(profiles::approved(dir).unwrap().unwrap().profile, draft);
    }

    #[tokio::test]
    async fn approval_continues_to_sprite_selection_without_creating_a_machine_or_session() {
        let mut h = harness(vec![]);
        h.app.open_sprite_picker();
        for key in [Enter, Enter, End, Enter, Enter] {
            h.press(key).await;
        }
        assert!(profiles::approved(h.home.path()).unwrap().is_none());
        h.press(Char('y')).await;
        assert!(matches!(
            h.app.mode,
            AppMode::Sprite(SpriteDialog {
                state: SpriteState::Target(_),
                ..
            })
        ));
        h.press(Esc).await;
        h.app.open_sprite_picker();
        h.press(Enter).await;
        assert!(matches!(
            h.app.mode,
            AppMode::Sprite(SpriteDialog {
                state: SpriteState::Target(_),
                ..
            })
        ));
        assert!(h.fake.creates().is_empty());
    }

    #[tokio::test]
    async fn settings_supports_manual_edits_and_reopens_saved_yaml_for_explicit_review() {
        let mut h = harness(vec![]);
        let home = h.home.path().to_owned();
        let approved = || profiles::approved(&home).unwrap();
        h.app.manage_profiles();
        for key in [End, Enter, Char('a')] {
            h.press(key).await;
        }
        h.app.handle_paste("tool gh");
        for key in [Enter, Enter, Char('y')] {
            h.press(key).await;
        }
        let first = approved().unwrap();
        assert_eq!(first.profile.tools, ["gh"]);
        h.app.manage_profiles();
        h.press(Char('e')).await;
        h.ctrl('u').await;
        let yaml = "schema: 1\nname: Rust\n# manual edit\ntools: [jq]\n";
        h.app.handle_paste(yaml);
        h.ctrl('s').await;
        h.press(Esc).await;
        assert_eq!(approved().as_ref(), Some(&first));
        assert_eq!(Draft::open(h.home.path(), None).unwrap().text, yaml);
        h.app.manage_profiles();
        h.press(Enter).await;
        assert_eq!(approved().as_ref(), Some(&first));
        h.press(Char('y')).await;
        let second = approved().unwrap();
        assert_eq!(second.revision, 2);
        assert_eq!(second.profile.tools, ["jq"]);
        assert!(h.fake.creates().is_empty());
    }
}
