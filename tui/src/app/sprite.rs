//! New sessions on Fly Sprites. Network and installation work runs off the UI thread.
use crossterm::event::{KeyCode, KeyEvent};
use session_core::client::SessionApi;
use session_core::model::{MachineView, ScopeRoot};
use std::path::PathBuf;
use std::sync::Arc;

use super::runtime::AppEvent;
use super::text_input::TextInput;
use super::types::{AccountStatus, AppMode, SpriteDialog, SpriteState};
use super::App;
use crate::{
    profiles,
    sprites::{self, provision, tasks, Step},
};

pub const TOKEN_PAGE: &str = "https://sprites.dev/account";

#[derive(Clone, Debug)]
pub enum Target {
    Saved(String),
    Fresh,
    Task(tasks::Task),
}
#[derive(Clone, Debug)]
pub struct Targets {
    pub profile: String,
    pub selected: usize,
    pub options: Vec<Target>,
}
#[derive(Clone, Debug)]
pub struct Changes {
    pub plan: provision::Plan,
    pub scroll: u16,
    pub profile: String,
    name: String,
    folder: ScopeRoot,
    machine: MachineView,
    home: PathBuf,
}

impl App {
    pub(super) fn open_new_sprite_session(&mut self, folder: ScopeRoot, api: Arc<dyn SessionApi>) {
        let Some(home) = self.rakumux_home() else {
            self.set_status("No Rakumux home for Sprite settings.");
            return;
        };
        match profiles::approved(&home) {
            Ok(Some(approved)) => {
                let saved = sprites::load(&home)
                    .sprite
                    .unwrap_or_else(|| sprites::DEFAULT_SPRITE.into());
                let mut options = vec![Target::Saved(saved), Target::Fresh];
                options.extend(tasks::list(&home).into_iter().map(Target::Task));
                let targets = Targets {
                    profile: format!("{} · v{}", approved.profile.name, approved.revision),
                    selected: 0,
                    options,
                };
                self.mode = AppMode::Sprite(SpriteDialog {
                    folder,
                    state: SpriteState::Target(targets),
                });
            }
            Ok(None) => self.prepare_sprite(folder, api),
            Err(e) => self.set_status(e),
        }
    }

    /// A manual close may be the end of a task. Never delete on detach or
    /// an agent's turn ending. Removal verifies open sessions again on Fly.
    pub(super) fn last_task_session(
        &self,
        id: &session_core::ids::SessionId,
    ) -> Option<tasks::Task> {
        let machine = self.list.get(id)?.machine.as_ref()?;
        if !machine.name.starts_with("raku-")
            || self.list.sessions().iter().any(|s| {
                &s.id != id
                    && s.status == session_core::model::SessionStatus::Live
                    && s.machine.as_ref().is_some_and(|m| m.id == machine.id)
            })
        {
            return None;
        }
        let home = self.rakumux_home()?;
        tasks::list(&home).into_iter().find(|task| {
            sprites::load(&task.path(&home)).machine.as_deref() == Some(machine.id.as_str())
        })
    }

    pub(super) fn offer_task_removal(&mut self, task: Option<tasks::Task>) {
        if let Some(task) = task {
            if matches!(self.mode, AppMode::Normal) && !self.creating_session {
                self.mode = AppMode::Sprite(SpriteDialog {
                    folder: self.current_folder(),
                    state: SpriteState::RemoveTask(task),
                });
            }
        }
    }

    pub fn list_task_sprites(&mut self) {
        let Some(home) = self.rakumux_home() else {
            return;
        };
        let options = tasks::list(&home).into_iter().map(Target::Task).collect();
        let targets = Targets {
            profile: "Task Sprites".into(),
            selected: 0,
            options,
        };
        self.mode = AppMode::Sprite(SpriteDialog {
            folder: self.current_folder(),
            state: SpriteState::Target(targets),
        });
    }

    pub fn sprite_action(&mut self, key: KeyEvent) {
        use KeyCode::*;
        if matches!(key.code, Esc | Char('q')) {
            self.mode = AppMode::Normal;
            return;
        }
        let (Some(api), Some(root)) = (self.connection.api(), self.rakumux_home()) else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        let AppMode::Sprite(dialog) = &mut self.mode else {
            return;
        };
        let folder = dialog.folder.clone();
        match &mut dialog.state {
            SpriteState::Target(targets) => match key.code {
                Up | Char('k') => targets.selected = targets.selected.saturating_sub(1),
                Down | Char('j') => {
                    targets.selected =
                        (targets.selected + 1).min(targets.options.len().saturating_sub(1))
                }
                Char('d') => {
                    if let Some(Target::Task(task)) = targets.options.get(targets.selected) {
                        dialog.state = SpriteState::RemoveTask(task.clone());
                    }
                }
                Enter => {
                    self.sprite_target = match targets.options.get(targets.selected) {
                        None => return,
                        Some(Target::Saved(_)) => None,
                        Some(Target::Fresh) => Some(tasks::fresh(&root)),
                        Some(Target::Task(task)) => Some(task.path(&root)),
                    };
                    self.prepare_sprite(folder, api);
                }
                _ => {}
            },
            SpriteState::RemoveTask(task) if key.code == Char('D') => {
                let task = task.clone();
                let account = matches!(self.account, AccountStatus::SignedIn(_))
                    .then(|| self.account_access.clone());
                dialog.state =
                    SpriteState::Preparing("Checking open sessions and removing task Sprite");
                self.exec.job(move || {
                    AppEvent::TaskRemoved(tasks::remove(
                        api.as_ref(),
                        &root,
                        &task,
                        account.as_deref(),
                    ))
                });
            }
            SpriteState::Changes(review) => {
                let install = match key.code {
                    Up | Char('k') => {
                        review.scroll = review.scroll.saturating_sub(1);
                        return;
                    }
                    Down | Char('j') => {
                        review.scroll = review.scroll.saturating_add(1);
                        return;
                    }
                    Char('y') if !review.plan.actions.is_empty() => true,
                    Char('n') => false,
                    Enter if review.plan.actions.is_empty() => false,
                    _ => return,
                };
                let review = review.clone();
                let size = self.terminal_size();
                let origin = self.folder_origin(&folder);
                self.creating_session = true;
                self.exec.job(move || {
                    if install {
                        let result = tasks::checked_client(&review.home, &review.machine).and_then(
                            |(client, name)| {
                                if name != review.plan.sprite {
                                    return Err("The Sprite changed. Review again.".into());
                                }
                                provision::apply(&client, &review.plan)
                            },
                        );
                        if let Err(e) = result {
                            return AppEvent::SpriteReview(Err(e));
                        }
                    }
                    super::project::prepare(
                        &review.home,
                        folder,
                        origin,
                        review.machine,
                        api.as_ref(),
                        size,
                        Some(review.name),
                    )
                });
                self.mode = AppMode::Normal;
                self.set_status(if install {
                    "Installing reviewed tools…"
                } else {
                    "Preparing project…"
                });
            }
            _ => {}
        }
    }

    pub(super) fn on_task_removed(&mut self, result: Result<String, String>) {
        self.mode = AppMode::Normal;
        self.set_status(match result {
            Ok(name) => format!("Removed {name}"),
            Err(e) => e,
        });
    }

    fn prepare_sprite(&mut self, folder: ScopeRoot, api: Arc<dyn SessionApi>) {
        let Some(root) = self.rakumux_home() else {
            return;
        };
        let home = self.sprite_target.clone().unwrap_or_else(|| root.clone());
        let origin = self.folder_origin(&folder);
        let size = self.terminal_size();
        let cli = self.sprite_cli_dir();
        self.creating_session = true;
        self.mode = AppMode::Normal;
        self.set_status("Preparing Sprite…");
        self.exec.job(move || {
            let machine = match sprites::connected(api.as_ref(), &home) {
                Ok(Some(machine)) => machine,
                Ok(None) => {
                    return AppEvent::SpriteNeeded {
                        folder,
                        found: sprites::load(&home)
                            .token
                            .map(|t| (t, "Rakumux"))
                            .or_else(|| sprites::found_token(&root, cli.as_deref())),
                    }
                }
                Err(e) => return AppEvent::Created { result: Err(e) },
            };
            let approved = match profiles::approved(&root) {
                Ok(a) => a,
                Err(e) => return AppEvent::SpriteReview(Err(e)),
            };
            if let Some(a) = approved {
                let plan = tasks::checked_client(&home, &machine)
                    .and_then(|(client, name)| provision::plan(&client, &name, &a.profile));
                match plan {
                    Ok(plan) if plan.actions.is_empty() && plan.notes.is_empty() => {}
                    Ok(plan) => {
                        return AppEvent::SpriteReview(Ok(Box::new(Changes {
                            plan,
                            home,
                            machine,
                            scroll: 0,
                            profile: format!("{} · v{}", a.profile.name, a.revision),
                            name: a.profile.name,
                            folder,
                        })))
                    }
                    Err(e) => return AppEvent::SpriteReview(Err(e)),
                }
                return super::project::prepare(
                    &home,
                    folder,
                    origin,
                    machine,
                    api.as_ref(),
                    size,
                    Some(a.profile.name),
                );
            }
            super::project::prepare(&home, folder, origin, machine, api.as_ref(), size, None)
        });
    }

    pub(super) fn on_sprite_review(&mut self, result: Result<Box<Changes>, String>) {
        self.creating_session = false;
        self.set_status("");
        let (folder, state) = match result {
            Ok(changes) => (changes.folder.clone(), SpriteState::Changes(changes)),
            Err(e) => (self.current_folder(), SpriteState::Problem(e)),
        };
        self.mode = AppMode::Sprite(SpriteDialog { folder, state });
    }
    pub(super) fn on_sprite_needed(
        &mut self,
        folder: ScopeRoot,
        found: Option<(String, &'static str)>,
    ) {
        self.creating_session = false;
        self.set_status("");
        let state = match found {
            Some((token, source)) => SpriteState::Found { token, source },
            None => SpriteState::Paste {
                input: TextInput::default(),
                error: None,
            },
        };
        self.mode = AppMode::Sprite(SpriteDialog { folder, state });
    }

    /// Set the Sprite up with `token`, then create the session. Signed in,
    /// the account enrols it for the feed.
    pub fn start_sprite_setup(&mut self, token: String) {
        let (Some(api), Some(home)) = (self.connection.api(), self.rakumux_home()) else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        let AppMode::Sprite(dialog) = &mut self.mode else {
            return;
        };
        dialog.state = SpriteState::Working { step: Step::Create };
        let task = self.sprite_target.clone();
        let signed_in = matches!(self.account, AccountStatus::SignedIn(_));
        let account = self.account_access.clone();
        let events = self.exec.events();
        self.exec.job(move || {
            let feed = signed_in.then_some(sprites::Feed {
                account: account.as_ref(),
            });
            let mut progress = |step| {
                let _ = events.send(AppEvent::SpriteStep(step));
            };
            let result = match task {
                Some(path) => tasks::connect(api.as_ref(), &path, &token, feed, &mut progress),
                None => sprites::connect(api.as_ref(), &home, &token, None, feed, &mut progress),
            };
            AppEvent::SpriteSetUp(result)
        });
    }

    pub(super) fn on_sprite_step(&mut self, step: Step) {
        if let AppMode::Sprite(SpriteDialog {
            state: SpriteState::Working { step: at },
            ..
        }) = &mut self.mode
        {
            *at = step;
        }
    }

    pub(super) fn on_sprite_set_up(&mut self, result: Result<sprites::Connected, String>) {
        let AppMode::Sprite(dialog) = &mut self.mode else {
            return;
        };
        dialog.state = match result {
            Ok(connected) => SpriteState::Ready {
                sprite: connected.machine.name,
                tools: connected.tools,
                feed: connected.feed,
            },
            Err(message) => SpriteState::Failed { message },
        };
    }

    /// Continue the original request without asking for a destination again.
    pub fn sprite_ready_done(&mut self) {
        let AppMode::Sprite(dialog) = &self.mode else {
            return;
        };
        let folder = dialog.folder.clone();
        self.mode = AppMode::Normal;
        let Some(api) = self.connection.api() else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        self.prepare_sprite(folder, api);
    }

    pub(super) fn on_sprite_env_failed(&mut self, error: String) {
        self.set_status(format!("The .env files weren't copied: {error}"));
    }

    /// Back to the token field after a failure, or to paste another one.
    pub fn sprite_paste_token(&mut self) {
        if let AppMode::Sprite(dialog) = &mut self.mode {
            dialog.state = SpriteState::Paste {
                input: TextInput::default(),
                error: None,
            };
        }
    }

    /// The Rakumux home: where `config.json` is.
    pub(super) fn rakumux_home(&self) -> Option<PathBuf> {
        self.config_path.as_ref()?.parent().map(PathBuf::from)
    }

    /// The `sprite` CLI's folder; never read in tests.
    fn sprite_cli_dir(&self) -> Option<PathBuf> {
        if cfg!(test) {
            None
        } else {
            sprites::cli_dir()
        }
    }

    /// Copy where tokens are made (OSC 52).
    pub fn copy_sprite_link(&mut self) {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(TOKEN_PAGE);
        self.write_clipboard("c", &data);
        self.set_status("Copied the link.");
    }

    /// The folder's repository's `origin`, which the Sprite session's new
    /// shell has the clone of typed for the user to run (Rakumux never runs
    /// git).
    pub(super) fn folder_origin(&self, folder: &ScopeRoot) -> Option<String> {
        self.folders
            .known
            .iter()
            .find(|project| project.path == *folder)
            .and_then(|project| project.git.as_ref())
            .and_then(|git| git.origin.clone())
    }
}
