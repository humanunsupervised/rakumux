//! Review one project's settings at launch. Only confirmation can stage data.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use session_core::api::{CheckoutPrefill, CreateSession, CAPABILITY_CHECKOUT_PREFILL};
use session_core::client::SessionApi;
use session_core::ids::SessionId;
use session_core::model::{MachineView, ScopeRoot};

use super::types::{AppMode, SpriteDialog, SpriteState};
use super::{App, AppEvent, TextInput};
use crate::sprites::{self, project::Project};

/// All inputs to this launch are captured at selection time. Neither a changed
/// folder selection nor another window's new default Sprite changes the target.
#[derive(Clone)]
pub struct Review {
    home: PathBuf,
    origin: String,
    pub(crate) machine: MachineView,
    pub(crate) source: String,
    pub(crate) profile: String,
    pub(crate) project: Project,
    pub(crate) cursor: usize,
    pub(crate) confirm: bool,
    pub(crate) remember: bool,
    pub(crate) edit: Option<TextInput>,
    pub(crate) error: Option<String>,
}

// AppMode derives Debug. Keep file contents and pasted URLs out of diagnostics.
impl std::fmt::Debug for Review {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Review").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Row {
    File(usize),
    Key(usize, usize),
    Service(usize),
    Warning(usize),
}

enum Action {
    Stay,
    Cancel,
    Launch,
    Skip,
}

impl Review {
    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (index, file) in self.project.files.iter().enumerate() {
            if !self.confirm {
                rows.push(Row::File(index));
            }
            if file.expanded || self.confirm {
                for (key, setting) in file.keys.iter().enumerate() {
                    if !self.confirm || setting.selected {
                        rows.push(Row::Key(index, key));
                    }
                }
            }
        }
        if let Some(compose) = &self.project.compose {
            for (index, service) in compose.services.iter().enumerate() {
                if !self.confirm || service.selected {
                    rows.push(Row::Service(index));
                }
            }
        }
        if !self.confirm {
            rows.extend((0..self.project.warnings.len()).map(Row::Warning));
        }
        rows
    }

    /// A paste has an effect only in an explicit URL edit.
    pub(crate) fn paste(&mut self, text: &str) {
        if let Some(edit) = &mut self.edit {
            if edit.value().len() + text.len() <= 4096 && !text.trim().chars().any(char::is_control)
            {
                edit.insert_str(text.trim());
                self.error = None;
            } else {
                self.error = Some("Paste one URL up to 4096 bytes.".into());
            }
        }
    }

    fn key(&mut self, key: KeyEvent) -> Action {
        self.error = None;
        let rows = self.rows();
        let row = rows.get(self.cursor).copied();
        if let (Some(input), Some(Row::Key(f, k))) = (&mut self.edit, row) {
            match key.code {
                KeyCode::Esc => self.edit = None,
                KeyCode::Enter => match self.project.files[f].keys[k].replace_url(input.value()) {
                    Ok(()) => {
                        self.edit = None;
                        if let Some(compose) = &mut self.project.compose {
                            compose.clear();
                        }
                    }
                    Err(error) => self.error = Some(error),
                },
                _ => {
                    input.handle_key(&key);
                }
            }
            return Action::Stay;
        }
        let last = rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = last,
            KeyCode::PageDown => self.cursor = (self.cursor + 8).min(last),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(8),
            KeyCode::Esc if self.confirm => {
                self.confirm = false;
                self.cursor = 0;
            }
            KeyCode::Esc => return Action::Cancel,
            KeyCode::Char('n') => return Action::Skip,
            KeyCode::Char('y') if self.confirm => return Action::Launch,
            _ if self.confirm => {}
            KeyCode::Char('r') => self.remember = !self.remember,
            KeyCode::Enter => {
                if self.project.selected() == 0
                    && self.project.compose_command().is_none()
                    && !self.remember
                {
                    return Action::Skip;
                }
                self.confirm = true;
                self.cursor = 0;
            }
            KeyCode::Right => {
                if let Some(Row::File(f)) = row {
                    self.project.files[f].expanded = true;
                }
            }
            KeyCode::Left => match row {
                Some(Row::File(f)) => self.project.files[f].expanded = false,
                Some(Row::Key(f, k)) => {
                    self.project.files[f].expanded = false;
                    self.cursor -= k + 1;
                }
                _ => {}
            },
            KeyCode::Char('e') => {
                if let Some(Row::Key(f, k)) = row {
                    if self.project.files[f].keys[k].editable() {
                        self.edit = Some(TextInput::default());
                    }
                }
            }
            KeyCode::Char(' ') => match row {
                Some(Row::File(f)) => {
                    let file = &mut self.project.files[f];
                    let select = !file.keys.iter().all(|k| k.selected);
                    for entry in &mut file.keys {
                        entry.selected = select;
                    }
                }
                Some(Row::Key(f, k)) => {
                    let entry = &mut self.project.files[f].keys[k];
                    entry.selected = !entry.selected;
                }
                Some(Row::Service(i)) => {
                    if let Some(compose) = &mut self.project.compose {
                        let service = &mut compose.services[i];
                        service.selected = !service.selected;
                    }
                }
                _ => {}
            },
            _ => {}
        }
        Action::Stay
    }
}

/// Build a request for a user-confirmed shell. Neither command is submitted.
/// Both paths enter the checkout before the same reviewed setup command.
fn request(
    folder: ScopeRoot,
    origin: Option<&str>,
    machine: &MachineView,
    cols: u16,
    rows: u16,
    setup: Option<String>,
) -> CreateSession {
    let mut prefill = origin.map(|url| sprites::clone_command(url, folder.path()));
    let existing_prefill = origin.zip(setup).map(|(origin, text)| {
        if let Some(clone) = &mut prefill {
            clone.push_str(" && ");
            clone.push_str(&text);
        }
        CheckoutPrefill {
            origin: origin.to_owned(),
            text,
        }
    });
    CreateSession {
        scope: Some(folder),
        name: None,
        cwd: None,
        argv: None,
        startup_cmds: vec![],
        env: vec![],
        cols,
        rows,
        machine: Some(machine.id.clone()),
        prefill,
        existing_prefill,
        first_input: None,
        workspace: None,
    }
}

/// Scan on the worker thread after picking a connected Sprite. A folder without
/// a known origin cannot be verified against a remote checkout.
pub(crate) fn prepare(
    home: &Path,
    folder: ScopeRoot,
    origin: Option<String>,
    machine: MachineView,
    api: &dyn SessionApi,
    (cols, rows): (u16, u16),
    profile: Option<String>,
) -> AppEvent {
    let source = sprites::folder_name(folder.path());
    let origin = origin.filter(|url| {
        !url.starts_with('-') && !url.chars().chain(source.chars()).any(char::is_control)
    });
    let profile = profile.unwrap_or_else(|| "Development".into());
    if let Some(url) = &origin {
        let project = Project::scan(home, folder.path(), url, &machine, &profile);
        if !project.files.is_empty() || project.compose.is_some() || !project.warnings.is_empty() {
            let review = Box::new(Review {
                home: home.to_owned(),
                origin: url.to_owned(),
                machine,
                source,
                profile,
                project,
                cursor: 0,
                confirm: false,
                remember: false,
                edit: None,
                error: None,
            });
            return AppEvent::ProjectReview { folder, review };
        }
    }
    AppEvent::Created {
        result: api.create(request(
            folder,
            origin.as_deref(),
            &machine,
            cols,
            rows,
            None,
        )),
    }
}

struct Setup {
    command: Option<String>,
    upload: Option<(String, Vec<u8>)>,
}

impl Setup {
    fn plan(project: &Project) -> Result<Self, String> {
        let mut commands = Vec::new();
        let upload = if project.selected() > 0 {
            let name = SessionId::generate().to_string();
            let path = sprites::env_archive_path(&name);
            // If any file exists, tar fails rather than overwriting it or
            // starting Compose with a mix of current and old settings.
            commands.push(format!(
                "(trap 'rm -f ~/{path}' EXIT; tar --keep-old-files -xf ~/{path})"
            ));
            Some((name, project.archive()?))
        } else {
            None
        };
        if let Some(command) = project.compose_command() {
            commands.push(command);
        }
        Ok(Self {
            command: (!commands.is_empty()).then(|| commands.join(" && ")),
            upload,
        })
    }
}

impl App {
    pub(super) fn on_project_review(&mut self, folder: ScopeRoot, review: Box<Review>) {
        self.creating_session = false;
        self.set_status("");
        self.mode = AppMode::Sprite(SpriteDialog {
            folder,
            state: SpriteState::Project(review),
        });
    }

    /// Run at most one transfer for this confirmation. The daemon checks the
    /// remote checkout identity before we send the private archive to Fly.
    pub(crate) fn project_key(&mut self, key: KeyEvent) {
        let AppMode::Sprite(SpriteDialog {
            state: SpriteState::Project(review),
            ..
        }) = &mut self.mode
        else {
            return;
        };
        let skip = match review.key(key) {
            Action::Cancel => {
                self.mode = AppMode::Normal;
                return;
            }
            Action::Stay => return,
            Action::Launch => false,
            Action::Skip => true,
        };
        let Some(api) = self.connection.api() else {
            review.error = Some("Not connected to the daemon.".into());
            return;
        };
        if !skip
            && !api
                .daemon_capabilities()
                .is_some_and(|caps| caps.iter().any(|cap| cap == CAPABILITY_CHECKOUT_PREFILL))
        {
            review.error = Some("Restart the updated daemon for setup, or press n to skip.".into());
            return;
        }
        let AppMode::Sprite(SpriteDialog {
            folder,
            state: SpriteState::Project(mut review),
        }) = std::mem::replace(&mut self.mode, AppMode::Normal)
        else {
            return;
        };
        let (cols, rows) = self.terminal_size();
        let events = self.exec.events();
        self.creating_session = true;
        self.set_status("Preparing the Sprite session…");
        self.exec.job(move || {
            let setup = if skip {
                Setup {
                    command: None,
                    upload: None,
                }
            } else {
                let prepare = || {
                    sprites::project::check_target(
                        &review.home,
                        &review.machine,
                        review.project.compose_command().is_some(),
                    )?;
                    if review.remember {
                        review.project.remember()?;
                    }
                    Setup::plan(&review.project)
                };
                match prepare() {
                    Ok(setup) => setup,
                    Err(error) => {
                        review.error = Some(error);
                        review.confirm = false;
                        review.cursor = 0;
                        return AppEvent::ProjectReview { folder, review };
                    }
                }
            };
            let create = request(
                folder,
                Some(&review.origin),
                &review.machine,
                cols,
                rows,
                setup.command,
            );
            let result = api.create(create);
            if let (Ok(_), Some((name, archive))) = (&result, setup.upload) {
                if let Err(error) =
                    sprites::stage_env(&review.home, review.machine.id.as_str(), &name, archive)
                {
                    let _ = events.send(AppEvent::Created { result });
                    return AppEvent::SpriteEnvFailed(error);
                }
            }
            AppEvent::Created { result }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::FakeApi;
    use ratatui::{backend::TestBackend, Terminal};

    fn press(review: &mut Review, code: KeyCode) -> Action {
        review.key(KeyEvent::from(code))
    }

    fn render(review: &Review, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| crate::components::project::draw(f, f.size(), review))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn machine() -> MachineView {
        MachineView {
            id: session_core::ids::MachineId::from_string("M1"),
            name: "dev-sprite".into(),
            url: "https://example.invalid".into(),
            state: Default::default(),
            version: None,
            error: None,
            added_at: 0,
        }
    }

    #[test]
    fn opt_in_and_confirmation_are_separate_and_the_command_never_contains_secrets() {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("config.env"),
            "DATABASE_URL=postgres://demo:password@localhost:5433/dev?token=querysecret\nTOKEN=hiddenvalue\n").unwrap();
        std::fs::write(
            root.path().join("compose.yaml"),
            "services:\n  db:\n    image: postgres:17\n",
        )
        .unwrap();
        let api = FakeApi::new(vec![]);
        let origin = "https://example.test/repository.git";
        let AppEvent::ProjectReview { folder, mut review } = prepare(
            home.path(),
            ScopeRoot::resolve(root.path()).unwrap(),
            Some(origin.into()),
            machine(),
            api.as_ref(),
            (95, 24),
            Some("Rust".into()),
        ) else {
            panic!("expected a project review")
        };
        assert!(api.state.lock().unwrap().sessions.is_empty());
        assert_eq!(review.home, home.path());
        assert!(matches!(press(&mut review, KeyCode::Enter), Action::Skip));
        assert!(matches!(
            press(&mut review, KeyCode::Char('y')),
            Action::Stay
        ));
        press(&mut review, KeyCode::Right);
        press(&mut review, KeyCode::Down);
        let shown = render(&review, 110, 24);
        assert!(shown.contains("postgres://localhost:5433/dev"));
        assert!(shown.contains("Loopback"));
        assert!(shown.contains("postgres:17"));
        assert!(shown.contains("Rust"));
        for secret in ["password", "querysecret", "hiddenvalue"] {
            assert!(!shown.contains(secret));
        }
        press(&mut review, KeyCode::Char('e'));
        review.paste("postgres://dev:replacement@remote:5432/db");
        assert!(!render(&review, 80, 24).contains("replacement"));
        assert!(!format!("{review:?}").contains("replacement"));
        press(&mut review, KeyCode::Enter);
        assert_eq!(review.project.selected(), 1);
        assert!(review.project.compose_command().is_none());
        press(&mut review, KeyCode::End);
        press(&mut review, KeyCode::Char(' '));
        assert!(matches!(press(&mut review, KeyCode::Enter), Action::Stay));
        assert!(review.confirm);
        let confirmation = render(&review, 112, 24);
        assert!(!confirmation.contains("replacement"));
        assert!(confirmation.contains("postgres://remote:5432/db"));
        assert!(confirmation.contains("docker compose"));
        assert!(matches!(press(&mut review, KeyCode::Enter), Action::Stay));
        assert!(matches!(
            press(&mut review, KeyCode::Char('n')),
            Action::Skip
        ));
        assert!(matches!(
            press(&mut review, KeyCode::Char('y')),
            Action::Launch
        ));
        let setup = Setup::plan(&review.project).unwrap();
        let (archive, _) = setup.upload.unwrap();
        let request = request(folder, Some(origin), &review.machine, 95, 24, setup.command);
        let existing = request.existing_prefill.unwrap();
        let fresh = request.prefill.unwrap();
        assert!(fresh.ends_with(&existing.text));
        assert_eq!(existing.origin, origin);
        assert!(existing.text.contains(&sprites::env_archive_path(&archive)));
        assert!(existing.text.contains("--keep-old-files"));
        assert!(existing
            .text
            .contains("docker compose -f compose.yaml up -d --no-deps db"));
        assert!(!fresh.contains("replacement"));
        assert!(!fresh.chars().any(char::is_control));
        assert!(
            request.env.is_empty()
                && request.startup_cmds.is_empty()
                && request.first_input.is_none()
        );
        for (w, h) in [(36, 16), (15, 6), (1, 1)] {
            render(&review, w, h);
        }
    }
}
