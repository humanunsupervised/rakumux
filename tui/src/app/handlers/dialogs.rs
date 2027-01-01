//! Keys while a dialog is open.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::types::{
    AccountDialogState, AppMode, AppResult, Destination, PairingState, SpriteState,
};
use crate::app::App;

pub async fn handle_dialog_key(app: &mut App, key: KeyEvent) -> AppResult {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        // Ctrl-c always closes the dialog (it never quits from one).
        if matches!(app.mode, AppMode::Account(_)) {
            app.close_account_dialog();
        } else if matches!(app.mode, AppMode::Devices(_)) {
            app.close_devices_dialog();
        } else if matches!(app.mode, AppMode::UsageOffer) {
            app.decline_usage_stats();
        } else if !dialog_busy(&app.mode) {
            app.mode = AppMode::Normal;
        }
        return AppResult::Continue;
    }
    match &app.mode {
        AppMode::Normal => {}
        AppMode::Folders(_) => super::folders::handle_folder_picker_key(app, key),
        AppMode::Sections(_) => super::sections::handle_section_picker_key(app, key),
        AppMode::History(_) => super::history::handle_history_key(app, key),
        AppMode::Workspaces(_) => super::workspaces::handle_workspaces_key(app, key),
        AppMode::Renaming(_) => handle_rename_key(app, key),
        AppMode::NewHeartbeat(_) => app.heartbeat_form_key(key),
        AppMode::FeedReply(_) => handle_feed_reply_key(app, key),
        AppMode::Confirm(_) => handle_confirm_key(app, key),
        AppMode::DaemonRestart(_) => return handle_daemon_restart_key(app, key),
        AppMode::Modal { .. } | AppMode::Upgrade(_) => {
            return super::settings::handle_settings_key(app, key)
        }
        AppMode::Welcome(_) => handle_welcome_key(app, key),
        AppMode::PhoneOffer => handle_phone_offer_key(app, key),
        AppMode::UsageOffer => handle_usage_offer_key(app, key),
        AppMode::Link(_) => handle_link_key(app, key),
        AppMode::NewSession(_) => handle_destination_key(app, key),
        AppMode::Sprite(_) => handle_sprite_key(app, key),
        AppMode::Pairing(_) => handle_pairing_key(app, key),
        AppMode::Account(_) => handle_account_key(app, key),
        AppMode::Devices(_) => handle_devices_key(app, key),
        AppMode::Auth(_) | AppMode::AuthEmail(_) | AppMode::AuthCode(_) => {
            super::auth::handle_auth_key(app, key).await
        }
    }
    AppResult::Continue
}

fn handle_destination_key(app: &mut App, key: KeyEvent) {
    let AppMode::NewSession(dialog) = &mut app.mode else {
        return;
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => dialog.destination = Destination::Local,
        KeyCode::Down | KeyCode::Char('j') => dialog.destination = Destination::Sprite,
        KeyCode::Tab | KeyCode::BackTab => {
            dialog.destination = match dialog.destination {
                Destination::Local => Destination::Sprite,
                Destination::Sprite => Destination::Local,
            }
        }
        KeyCode::Enter => {
            let destination = dialog.destination;
            app.confirm_destination(destination);
        }
        KeyCode::Esc | KeyCode::Char('q') => app.mode = AppMode::Normal,
        _ => {}
    }
}

/// The Sprite dialog: a found token is used (`y`/Enter) or another pasted
/// (`n`); the token field takes typing and pastes, Enter sets up, Ctrl-o
/// copies where tokens are made; a failure is tried again with `r`; Enter on the ready card opens the session; `y`/Enter or
/// `n` says whether a folder's `.env` files are copied.
fn handle_sprite_key(app: &mut App, key: KeyEvent) {
    let AppMode::Sprite(dialog) = &mut app.mode else {
        return;
    };
    match &mut dialog.state {
        SpriteState::Found { token, .. } => match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let token = token.clone();
                app.start_sprite_setup(token);
            }
            KeyCode::Char('n') => app.sprite_paste_token(),
            KeyCode::Esc | KeyCode::Char('q') => app.mode = AppMode::Normal,
            _ => {}
        },
        SpriteState::Paste { input, error } => match key.code {
            KeyCode::Esc => app.mode = AppMode::Normal,
            KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.copy_sprite_link()
            }
            KeyCode::Enter if input.value().trim().is_empty() => {
                *error = Some("Paste your Sprites token first.".into());
            }
            KeyCode::Enter => {
                let token = input.value().trim().to_string();
                app.start_sprite_setup(token);
            }
            _ => {
                if input.handle_key(&key) {
                    *error = None;
                }
            }
        },
        SpriteState::Working { .. } => {}
        SpriteState::Failed { .. } => match key.code {
            KeyCode::Char('r') | KeyCode::Enter => app.sprite_paste_token(),
            KeyCode::Esc | KeyCode::Char('q') => app.mode = AppMode::Normal,
            _ => {}
        },
        SpriteState::Ready { .. } => match key.code {
            KeyCode::Enter => app.sprite_ready_done(),
            KeyCode::Esc | KeyCode::Char('q') => app.mode = AppMode::Normal,
            _ => {}
        },
        SpriteState::Profile(_) => app.profile_key(key),
        SpriteState::Project(_) => app.project_key(key),
        SpriteState::Target(_)
        | SpriteState::RemoveTask(_)
        | SpriteState::Changes(_)
        | SpriteState::Problem(_) => app.sprite_action(key),
        SpriteState::Preparing(_) => {}
    }
}

/// The welcome tour: `←`/`→` (`h`/`l`, Tab) move, Enter goes on and
/// finishes on the last card, Space (`d`) on any card ticks "Don't show
/// this on startup", Esc (`q`) closes.
fn handle_welcome_key(app: &mut App, key: KeyEvent) {
    let AppMode::Welcome(mut state) = app.mode else {
        return;
    };
    let last = crate::components::welcome::CARDS - 1;
    match key.code {
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
            state.card = (state.card + 1).min(last)
        }
        KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
            state.card = state.card.saturating_sub(1)
        }
        KeyCode::Enter if state.card < last => state.card += 1,
        KeyCode::Char(' ') | KeyCode::Char('d') => state.dont_show = !state.dont_show,
        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
            return app.close_welcome(state.dont_show)
        }
        _ => return,
    }
    app.mode = AppMode::Welcome(state);
}

fn dialog_busy(mode: &AppMode) -> bool {
    match mode {
        AppMode::Folders(d) => d.busy,
        AppMode::Renaming(d) => d.busy,
        AppMode::NewHeartbeat(d) => d.busy,
        AppMode::FeedReply(d) => d.busy,
        AppMode::DaemonRestart(d) => d.restarting,
        AppMode::Upgrade(d) => d.installing,
        AppMode::Sprite(d) => matches!(
            d.state,
            SpriteState::Working { .. } | SpriteState::Preparing(_)
        ),
        _ => false,
    }
}

fn handle_rename_key(app: &mut App, key: KeyEvent) {
    let AppMode::Renaming(dialog) = &mut app.mode else {
        return;
    };
    if dialog.busy {
        return;
    }
    match key.code {
        KeyCode::Esc => app.mode = AppMode::Normal,
        KeyCode::Enter => app.submit_rename(),
        _ => {
            if dialog.input.handle_key(&key) {
                dialog.error_message = None;
            }
        }
    }
}

/// The reply box: Enter sends, Esc closes (what was written is dropped).
fn handle_feed_reply_key(app: &mut App, key: KeyEvent) {
    let AppMode::FeedReply(dialog) = &mut app.mode else {
        return;
    };
    if dialog.busy {
        return;
    }
    let accept_suggestion = key.code == KeyCode::Char(' ')
        && key.modifiers == KeyModifiers::NONE
        && dialog.error_message.is_none()
        && dialog.input.value().is_empty()
        && dialog
            .suggestion
            .as_deref()
            .is_some_and(|suggestion| !suggestion.is_empty());
    if accept_suggestion {
        if let Some(suggestion) = dialog.suggestion.take() {
            dialog.input.insert_str(&suggestion);
        }
        dialog.suggestion_request = None;
        return;
    }
    match key.code {
        KeyCode::Esc => app.mode = AppMode::Normal,
        KeyCode::Enter => {
            dialog.suggestion = None;
            dialog.suggestion_request = None;
            app.submit_feed_reply();
        }
        _ => {
            if dialog.input.handle_key(&key) {
                dialog.error_message = None;
                dialog.suggestion = None;
                dialog.suggestion_request = None;
            }
        }
    }
}

fn handle_confirm_key(app: &mut App, key: KeyEvent) {
    let AppMode::Confirm(dialog) = &app.mode else {
        return;
    };
    match key.code {
        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
            let action = dialog.action.clone();
            app.run_confirmed(action);
        }
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
            app.mode = AppMode::Normal
        }
        _ => {}
    }
}

/// "Use Rakumux from your phone?": `y`/Enter turns phone access on and
/// shows how to pair, `n`/Esc declines (`rakumux remote on` can turn it on
/// later).
/// A footer link's dialog: `c` copies its URL, Esc (Enter, `q`) closes it.
fn handle_link_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('c') | KeyCode::Char('C') => app.copy_link(),
        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => app.mode = AppMode::Normal,
        _ => {}
    }
}

fn handle_phone_offer_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => app.turn_phone_access_on(),
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
            app.decline_phone_access()
        }
        _ => {}
    }
}

fn handle_usage_offer_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => app.accept_usage_stats(),
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
            app.decline_usage_stats()
        }
        _ => {}
    }
}

/// The pairing dialog: Esc (Enter, `q`) closes it, `x` turns phone access
/// off; when it's off, `y`/Enter turns it on. Nothing while waiting for the
/// server.
fn handle_pairing_key(app: &mut App, key: KeyEvent) {
    let AppMode::Pairing(dialog) = &app.mode else {
        return;
    };
    if dialog.busy() {
        return;
    }
    match (&dialog.state, key.code) {
        (PairingState::Off, KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y')) => {
            app.turn_phone_access_on()
        }
        (_, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) => app.close_pairing(),
        (PairingState::Ready(_), KeyCode::Char('x') | KeyCode::Char('X')) => {
            app.turn_phone_access_off()
        }
        (PairingState::Failed(_), KeyCode::Char('x') | KeyCode::Char('X'))
            if app.phone_enabled == Some(true) =>
        {
            app.turn_phone_access_off()
        }
        _ => {}
    }
}

/// The paired devices dialog: `n` (Enter with none) pairs a device, `↑`/`↓`
/// select, `d` twice forgets the selected one; while a device waits for an
/// answer `y` pairs it and `n` doesn't; Enter after a pairing ended goes back
/// to the list; Esc (`q`) closes, cancelling a pairing under way.
fn handle_devices_key(app: &mut App, key: KeyEvent) {
    use crate::app::types::DevicesState;
    use rakumux_sensagent::signing::pairing::PairingState as Signer;
    let AppMode::Devices(dialog) = &mut app.mode else {
        return;
    };
    if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
        app.close_devices_dialog();
        return;
    }
    if dialog.busy() {
        return;
    }
    match (&dialog.state, key.code) {
        (DevicesState::Pairing(view), code) => match (&view.state, code) {
            (Signer::Proposed { .. }, KeyCode::Char('y') | KeyCode::Char('Y')) => {
                app.answer_device(true)
            }
            (Signer::Proposed { .. }, KeyCode::Char('n') | KeyCode::Char('N')) => {
                app.answer_device(false)
            }
            (Signer::Paired { .. } | Signer::Failed { .. }, KeyCode::Enter) => {
                app.open_devices_dialog()
            }
            _ => {}
        },
        (DevicesState::Failed(_), KeyCode::Enter) => app.open_devices_dialog(),
        (DevicesState::List, KeyCode::Char('n')) => app.start_device_pairing(),
        (DevicesState::List, KeyCode::Enter) if dialog.devices.is_empty() => {
            app.start_device_pairing()
        }
        (DevicesState::List, KeyCode::Up | KeyCode::Char('k')) => {
            dialog.selected = dialog.selected.saturating_sub(1);
            dialog.removing = false;
        }
        (DevicesState::List, KeyCode::Down | KeyCode::Char('j')) => {
            dialog.selected = (dialog.selected + 1).min(dialog.devices.len().saturating_sub(1));
            dialog.removing = false;
        }
        (DevicesState::List, KeyCode::Char('d')) if !dialog.devices.is_empty() => {
            if dialog.removing {
                app.forget_device();
            } else {
                dialog.removing = true;
            }
        }
        _ => {}
    }
}

/// The account dialog: Enter signs in (or tries again), `c` copies the
/// sign-in link, `o` signs out, Esc (`q`) closes and abandons a sign-in under way. Only Esc while waiting
/// for the service.
fn handle_account_key(app: &mut App, key: KeyEvent) {
    let AppMode::Account(dialog) = &app.mode else {
        return;
    };
    let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'));
    if dialog.busy() {
        if key.code == KeyCode::Esc {
            app.close_account_dialog();
        }
        return;
    }
    match (&dialog.state, key.code) {
        _ if close => app.close_account_dialog(),
        (AccountDialogState::SignedOut | AccountDialogState::Failed(_), KeyCode::Enter) => {
            app.start_sign_in()
        }
        (AccountDialogState::SignedIn(_), KeyCode::Char('o') | KeyCode::Char('O')) => {
            app.sign_out()
        }
        (AccountDialogState::SignedIn(_), KeyCode::Enter) => app.close_account_dialog(),
        (AccountDialogState::Waiting(_), KeyCode::Char('c') | KeyCode::Char('C')) => {
            app.copy_sign_in_link()
        }
        _ => {}
    }
}

fn handle_daemon_restart_key(app: &mut App, key: KeyEvent) -> AppResult {
    let AppMode::DaemonRestart(dialog) = &app.mode else {
        return AppResult::Continue;
    };
    if dialog.restarting {
        return AppResult::Continue;
    }
    // An older daemon still works: restarting it ends the running sessions
    // unless it restarts in place, so then only `y` does, never a stray
    // Enter. Asked for, declining (or `q`) only closes it.
    let outdated = !dialog.missing.is_empty();
    if dialog.requested {
        match key.code {
            KeyCode::Enter if !dialog.in_place => {}
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => app.restart_daemon(),
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                app.mode = AppMode::Normal;
                app.set_status("The server keeps running as it is.");
            }
            _ => {}
        }
        return AppResult::Continue;
    }
    match key.code {
        KeyCode::Enter if outdated && !dialog.in_place => {}
        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => app.restart_daemon(),
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') if outdated => {
            app.mode = AppMode::Normal;
            app.set_status(
                "Kept the older server: what it can't show waits for \
                 `rakumux daemon restart`.",
            );
        }
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
            app.mode = AppMode::Normal;
            app.set_status("Daemon restart declined. Ctrl-r to try again, q to quit.");
        }
        KeyCode::Char('q') => return AppResult::Exit,
        _ => {}
    }
    AppResult::Continue
}
