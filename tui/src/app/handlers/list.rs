//! Keys in Rakumux mode: the session list (Sidebar) or tab bar (Tabs)
//! has the keys, and the session is previewed. Arrows and Vim keys both
//! move (←/→ switch the list's tabs); Enter (or `i`) goes into a session;
//! Esc cancels what's pending, then goes back to the session Rakumux mode
//! was entered from. `f` shows the left column's Inbox with the keys and
//! `B` its Heartbeats (again: back to the sessions), `t` the drawer, rtop, with
//! the keys (again: hides it); with them, the moves go through the Inbox's
//! cards, the heartbeats or rtop's rows, Enter reads a reply or goes into a
//! row's session and Esc gives them back (`App::panel_key`).
//! `b` hides Master detail's list beside the session, and shows it again.
//! `T` opens the terminal panel where it was last placed, `|` beside the
//! session and `-` below it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::settings::{open_help, open_settings};
use crate::app::types::{AppMode, AppResult, AuthMenu};
use crate::app::{App, Selection};
use crate::help::KeyAction;
use crate::layout::PanelPlacement;
use crate::usage::ActionVia;

pub fn handle_list_key(app: &mut App, key: KeyEvent) -> AppResult {
    if app.list.filter_editing {
        handle_filter_key(app, key);
        return AppResult::Continue;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // The second key of `gg`; anything else drops the first.
    if let Some(first) = app.pending_key.take() {
        match (first, key.code) {
            ('g', KeyCode::Char('g')) if !ctrl && !alt && app.panel_has_keys() => {
                app.record_action(KeyAction::Top, ActionVia::Key);
                app.panel_to_top();
                return AppResult::Continue;
            }
            ('g', KeyCode::Char('g')) if !ctrl && !alt => {
                app.record_action(KeyAction::Top, ActionVia::Key);
                app.move_selection(-(app.list.row_count() as isize));
                return AppResult::Continue;
            }
            // Esc only cancels the pending key.
            (_, KeyCode::Esc) => return AppResult::Continue,
            _ => {}
        }
    }
    if app.rakumux_key.matches(&key) {
        app.record_action(KeyAction::BackToSession, ActionVia::Key);
        app.return_to_session();
        return AppResult::Continue;
    }
    if let Some(delta) = app.cycle_direction(&key) {
        app.record_action(
            if delta >= 0 {
                KeyAction::NextSession
            } else {
                KeyAction::PreviousSession
            },
            ActionVia::Key,
        );
        if app.panel_has_keys() {
            app.move_panel_selection(delta as isize);
        } else {
            app.cycle_session(delta);
        }
        return AppResult::Continue;
    }
    if app.panel_has_keys() && app.panel_key(key) {
        return AppResult::Continue;
    }
    match key.code {
        KeyCode::Char('c') if ctrl => {
            app.record_action(KeyAction::Quit, ActionVia::Key);
            return AppResult::Exit;
        }
        KeyCode::Char('r') if ctrl => {
            app.record_action(KeyAction::Reload, ActionVia::Key);
            app.refresh();
        }
        KeyCode::Char('d') if ctrl => {
            app.record_action(KeyAction::HalfPageDown, ActionVia::Key);
            app.move_half_page(1);
        }
        KeyCode::Char('u') if ctrl => {
            app.record_action(KeyAction::HalfPageUp, ActionVia::Key);
            app.move_half_page(-1);
        }
        KeyCode::Char('e') if ctrl => {
            app.record_action(KeyAction::ScrollForward, ActionVia::Key);
            app.scroll_preview(-1);
        }
        KeyCode::Char('y') if ctrl => {
            app.record_action(KeyAction::ScrollBack, ActionVia::Key);
            app.scroll_preview(1);
        }
        // No shortcut uses this Ctrl or Alt: it's the plain key. A phone's
        // key bar (Termius' ctrl and alt) or a held modifier on a hardware
        // keyboard sends them with keys the user means plainly: Ctrl-↑ moves,
        // Alt-q quits.
        _ if ctrl || alt => {
            let plain = KeyEvent::new(
                key.code,
                key.modifiers - (KeyModifiers::CONTROL | KeyModifiers::ALT),
            );
            return handle_list_key(app, plain);
        }
        KeyCode::Char('q') => {
            app.record_action(KeyAction::Quit, ActionVia::Key);
            return AppResult::Exit;
        }
        // ←/→ go along the list's tabs wherever the selection is (`h`/`l`
        // on the top row, where Enter opens the active one's modal); ↑/↓
        // go through the sessions.
        KeyCode::Left => {
            app.record_action(KeyAction::PreviousTab, ActionVia::Key);
            app.switch_tab(-1);
        }
        KeyCode::Right => {
            app.record_action(KeyAction::NextTab, ActionVia::Key);
            app.switch_tab(1);
        }
        KeyCode::Char('h') if on_tabs(app) => {
            app.record_action(KeyAction::PreviousTab, ActionVia::Key);
            app.switch_tab(-1);
        }
        KeyCode::Char('l') if on_tabs(app) => {
            app.record_action(KeyAction::NextTab, ActionVia::Key);
            app.switch_tab(1);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.record_action(KeyAction::PreviousSession, ActionVia::Key);
            app.step(-1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.record_action(KeyAction::NextSession, ActionVia::Key);
            app.step(1);
        }
        KeyCode::Home => {
            app.record_action(KeyAction::Top, ActionVia::Key);
            app.move_selection(-(app.list.row_count() as isize));
        }
        KeyCode::End | KeyCode::Char('G') => {
            app.record_action(KeyAction::Bottom, ActionVia::Key);
            app.move_selection(app.list.row_count() as isize);
        }
        KeyCode::Char('g') => app.pending_key = Some('g'),
        KeyCode::Char('{') => {
            app.record_action(KeyAction::PreviousFolder, ActionVia::Key);
            app.move_to_folder_group(-1);
        }
        KeyCode::Char('}') => {
            app.record_action(KeyAction::NextFolder, ActionVia::Key);
            app.move_to_folder_group(1);
        }
        KeyCode::PageUp => {
            app.record_action(KeyAction::ScrollBack, ActionVia::Key);
            let page = app.preview_page();
            app.scroll_preview(page);
        }
        KeyCode::PageDown => {
            app.record_action(KeyAction::ScrollForward, ActionVia::Key);
            let page = app.preview_page();
            app.scroll_preview(-page);
        }
        KeyCode::Enter | KeyCode::Char('i') | KeyCode::Char('l') => {
            app.record_action(KeyAction::GoIn, ActionVia::Key);
            app.activate_selected();
        }
        KeyCode::Tab => {
            app.record_action(KeyAction::LastSession, ActionVia::Key);
            app.go_to_last_session();
        }
        KeyCode::Char(digit @ '1'..='9') => {
            app.record_action(KeyAction::NumberedSession, ActionVia::Key);
            app.go_into_nth(digit as usize - '0' as usize);
        }
        KeyCode::Char('n') => {
            app.record_action(KeyAction::NewSession, ActionVia::Key);
            app.open_new_session();
        }
        KeyCode::Char('N') => {
            app.record_action(KeyAction::SpriteToggle, ActionVia::Key);
            app.toggle_sprite();
        }
        KeyCode::Char('T') => {
            app.record_action(KeyAction::TerminalPanel, ActionVia::Key);
            app.toggle_terminal_panel();
        }
        KeyCode::Char('|') => {
            app.record_action(KeyAction::TerminalPanelBeside, ActionVia::Key);
            app.terminal_panel_at(PanelPlacement::Beside);
        }
        KeyCode::Char('-') => {
            app.record_action(KeyAction::TerminalPanelBelow, ActionVia::Key);
            app.terminal_panel_at(PanelPlacement::Below);
        }
        KeyCode::Char('t') => {
            app.record_action(KeyAction::Rtop, ActionVia::Key);
            app.toggle_rtop();
        }
        KeyCode::Char('H') => {
            app.record_action(KeyAction::SessionHistory, ActionVia::Key);
            app.open_history();
        }
        KeyCode::Char('w') => {
            app.record_action(KeyAction::Workspaces, ActionVia::Key);
            app.workspaces_key();
        }
        KeyCode::Char('W') => {
            app.record_action(KeyAction::MoveToWorkspace, ActionVia::Key);
            app.open_move_to_workspace();
        }
        KeyCode::Char('D') => {
            app.record_action(KeyAction::PairDevice, ActionVia::Key);
            app.pair_device();
        }
        KeyCode::Char('B') => {
            app.record_action(KeyAction::Beats, ActionVia::Key);
            app.toggle_beats();
        }
        KeyCode::Char('b') => {
            app.record_action(KeyAction::HideList, ActionVia::Key);
            app.toggle_list();
        }
        KeyCode::Char('f') => {
            app.record_action(KeyAction::Feed, ActionVia::Key);
            app.toggle_feed();
        }
        KeyCode::Char('*') => {
            app.record_action(KeyAction::Pinned, ActionVia::Key);
            app.show_pinned();
        }
        KeyCode::Char('v') => {
            app.record_action(KeyAction::CycleLayout, ActionVia::Key);
            app.set_layout(app.next_layout());
        }
        KeyCode::Char('p') => {
            app.record_action(KeyAction::Pin, ActionVia::Key);
            app.toggle_pin();
        }
        KeyCode::Char(' ') => app.toggle_selected_section(),
        KeyCode::Char('s') => {
            app.record_action(KeyAction::Retitle, ActionVia::Key);
            app.retitle_selected();
        }
        KeyCode::Char('e') => {
            app.record_action(KeyAction::Places, ActionVia::Key);
            app.toggle_places();
        }
        KeyCode::Char('E') => {
            app.record_action(KeyAction::AllPlaces, ActionVia::Key);
            app.toggle_all_places();
        }
        KeyCode::Char('y') => {
            app.record_action(KeyAction::CopyPlace, ActionVia::Key);
            app.copy_place();
        }
        KeyCode::Char('J') => {
            app.record_action(KeyAction::MoveDown, ActionVia::Key);
            app.move_selected_session(1);
        }
        KeyCode::Char('K') => {
            app.record_action(KeyAction::MoveUp, ActionVia::Key);
            app.move_selected_session(-1);
        }
        KeyCode::Char('P') => {
            app.record_action(KeyAction::FilterFolders, ActionVia::Key);
            app.open_folder_picker();
        }
        KeyCode::Char('r') => {
            app.record_action(KeyAction::Rename, ActionVia::Key);
            app.open_rename();
        }
        KeyCode::Char('R') => {
            app.record_action(KeyAction::Restart, ActionVia::Key);
            app.request_restart();
        }
        KeyCode::Char('S') => {
            app.record_action(KeyAction::RestartServer, ActionVia::Key);
            app.request_server_restart();
        }
        // A second `d` is ignored by the dialog, so `dd` works too without
        // bypassing the explicit deletion confirmation.
        KeyCode::Char('d') => {
            app.record_action(KeyAction::Delete, ActionVia::Key);
            app.confirm_delete();
        }
        KeyCode::Char('x') => {
            app.record_action(KeyAction::Close, ActionVia::Key);
            app.confirm_close();
        }
        KeyCode::Char('z') => {
            app.record_action(KeyAction::Zoom, ActionVia::Key);
            app.zoom_into_selected();
        }
        KeyCode::Char('/') => {
            app.record_action(KeyAction::Filter, ActionVia::Key);
            app.list.filter_editing = true;
        }
        KeyCode::Char('\\') => {
            app.record_action(KeyAction::SendRakumuxKey, ActionVia::Key);
            app.send_rakumux_key();
        }
        // Cancel first (the filter), then back to the session.
        KeyCode::Esc => {
            if app.list.filter.is_empty() {
                app.record_action(KeyAction::BackToSession, ActionVia::Key);
                app.return_to_session();
            } else {
                app.list.filter.set("");
                app.reconcile_detail();
            }
        }
        KeyCode::Char('?') => {
            app.record_action(KeyAction::Help, ActionVia::Key);
            open_help(app);
        }
        KeyCode::Char(',') | KeyCode::Char('o') => {
            app.record_action(KeyAction::Settings, ActionVia::Key);
            open_settings(app);
        }
        KeyCode::Char('U') => {
            app.record_action(KeyAction::CheckForUpdate, ActionVia::Key);
            app.open_upgrade_dialog();
        }
        KeyCode::Char('a') if app.flags.auth => {
            let items = if app.auth.has_session() {
                vec!["Manage subscription", "View account", "Sign out"]
            } else {
                vec!["Sign in", "Sign up"]
            };
            app.mode = AppMode::Auth(AuthMenu { items, selected: 0 });
        }
        KeyCode::Char('a') => {
            app.record_action(KeyAction::Account, ActionVia::Key);
            app.account_key();
        }
        KeyCode::Char('c') => {
            app.record_action(KeyAction::QuitAndCd, ActionVia::Key);
            match app.selected_cwd() {
                Some(cwd) => return AppResult::SwitchDirectory(cwd),
                None => app.set_status("Select a session to cd into its folder."),
            }
        }
        _ => {}
    }
    AppResult::Continue
}

/// The top row (the tabs) is selected.
fn on_tabs(app: &App) -> bool {
    app.list.selection() == &Selection::Folders
}

/// `/` filter: typing narrows the list; Enter keeps the filter, Esc
/// clears it.
fn handle_filter_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => app.list.filter_editing = false,
        KeyCode::Esc => {
            app.list.filter_editing = false;
            app.list.filter.set("");
        }
        KeyCode::Up => app.move_selection(-1),
        KeyCode::Down => app.move_selection(1),
        _ => {
            app.list.filter.handle_key(&key);
        }
    }
    app.list.ensure_selection_visible();
    app.reconcile_detail();
}
