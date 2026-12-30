use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use session_core::usage::UsageSettings;

use super::{period, Spend};

const GROUPS: [&str; 12] = [
    "harness",
    "workspace",
    "session",
    "provider",
    "model",
    "effort",
    "machine",
    "day",
    "hour",
    "status",
    "delegated",
    "run",
];

impl Spend {
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if self.input.is_some() {
            self.input_key(key);
            return false;
        }

        match key.code {
            KeyCode::Esc => self.escape(),
            KeyCode::Left => {
                self.dashboard = false;
                self.cycle_group(-1);
                false
            }
            KeyCode::Right => {
                self.dashboard = false;
                self.cycle_group(1);
                false
            }
            KeyCode::Up => {
                self.dashboard = false;
                self.move_selection(-1);
                false
            }
            KeyCode::Down => {
                self.dashboard = false;
                self.move_selection(1);
                false
            }
            KeyCode::Enter => {
                self.dashboard = false;
                self.enter();
                false
            }
            KeyCode::Char('1') => {
                self.choose_period("today");
                false
            }
            KeyCode::Char('2') => {
                self.choose_period("7d");
                false
            }
            KeyCode::Char('3') => {
                self.choose_period("month");
                false
            }
            KeyCode::Char('4') => {
                self.choose_period("1h");
                false
            }
            KeyCode::Char('5') => {
                self.choose_period("2h");
                false
            }
            KeyCode::Char('6') => {
                self.choose_period("4h");
                false
            }
            KeyCode::Char('7') => {
                self.choose_period("8h");
                false
            }
            KeyCode::Char('8') => {
                self.choose_period("12h");
                false
            }
            KeyCode::Char('9') => {
                self.choose_period("24h");
                false
            }
            KeyCode::Char('/') => {
                self.begin_input('/');
                false
            }
            KeyCode::Char('z') => {
                self.begin_input('z');
                false
            }
            KeyCode::Char('s') => {
                self.scope_session();
                false
            }
            KeyCode::Char('w') => {
                self.scope_workspace();
                false
            }
            KeyCode::Char('a') => {
                self.all_scopes();
                false
            }
            KeyCode::Char('r') => {
                self.refresh_rolling();
                false
            }
            KeyCode::Char('p') => {
                self.begin_input('p');
                false
            }
            KeyCode::Char('d') => {
                self.dashboard = !self.dashboard;
                false
            }
            KeyCode::Char('m') => {
                if self.dashboard {
                    self.reported = !self.reported;
                }
                false
            }
            KeyCode::Char('[') => {
                self.page(-1);
                false
            }
            KeyCode::Char(']') => {
                self.page(1);
                false
            }
            _ => false,
        }
    }

    fn input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.input = None;
            }
            KeyCode::Backspace => {
                if let Some(buffer) = self.input.as_mut() {
                    if buffer.len() > 1 {
                        buffer.pop();
                    }
                }
            }
            KeyCode::Enter => {
                let buffer = self.input.take().unwrap_or_default();
                self.confirm_input(&buffer);
            }
            KeyCode::Char(character)
                if !character.is_control()
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if let Some(buffer) = self.input.as_mut() {
                    buffer.push(character);
                }
            }
            _ => {}
        }
    }

    fn confirm_input(&mut self, buffer: &str) {
        let mut chars = buffer.chars();
        let mode = chars.next();
        let value: String = chars.collect();

        match mode {
            Some('/') => self.confirm_custom(value.trim()),
            Some('z') => self.confirm_zone(value.trim()),
            Some('p') => self.confirm_privacy(&value),
            _ => {}
        }
    }

    fn confirm_custom(&mut self, value: &str) {
        if !valid_custom(value) {
            self.error = Some("custom range must be YYYY-MM-DD..YYYY-MM-DD".to_string());
            return;
        }

        if self.set_period(value.to_string(), self.zone) {
            self.error = None;
            self.reset_refresh();
        } else {
            self.error = Some("invalid custom range".to_string());
        }
    }

    fn confirm_zone(&mut self, value: &str) {
        let zone = if value.is_empty() {
            None
        } else {
            match value.parse::<i32>() {
                Ok(minutes) => Some(minutes),
                Err(_) => {
                    self.error = Some("UTC offset must be whole minutes".to_string());
                    return;
                }
            }
        };

        let previous = self.zone;
        self.zone = zone;
        if self.period.is_empty() || self.set_period(self.period.clone(), self.zone) {
            if self.period.is_empty() {
                if let Some(minutes) = zone {
                    self.query.offset_minutes = minutes;
                }
            }
            self.error = None;
            self.reset_refresh();
        } else {
            self.zone = previous;
            self.error = Some("invalid period".to_string());
        }
    }

    fn confirm_privacy(&mut self, value: &str) {
        match privacy_settings(value) {
            Ok(settings) => {
                self.reset_position();
                self.configure(settings);
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
    }

    fn begin_input(&mut self, mode: char) {
        self.input = Some(mode.to_string());
        self.error = None;
    }

    fn choose_period(&mut self, period: &str) {
        if self.set_period(period.to_string(), self.zone) {
            self.error = None;
            self.reset_refresh();
        } else {
            self.error = Some("invalid period".to_string());
        }
    }

    fn refresh_rolling(&mut self) {
        let Some(window_ms) = period::rolling_ms(&self.period) else {
            self.refresh();
            return;
        };

        let current_ms = self.query.to_ms.saturating_sub(self.query.from_ms);
        if self.query.to_ms > self.query.from_ms && current_ms < window_ms {
            self.refresh();
            return;
        }

        match period::bounds(&self.period, chrono::Utc::now(), self.zone) {
            Ok((from_ms, to_ms, offset_minutes)) => {
                self.query.from_ms = from_ms;
                self.query.to_ms = to_ms;
                self.query.offset_minutes = offset_minutes;
            }
            Err(error) => {
                self.error = Some(error);
                return;
            }
        }
        self.refresh();
    }

    fn cycle_group(&mut self, step: isize) {
        if step == 0 {
            return;
        }

        let len = GROUPS.len();
        let current = GROUPS
            .iter()
            .position(|group| *group == self.query.group_by.as_str());
        let next = match current {
            Some(index) if step > 0 => (index + 1) % len,
            Some(index) => (index + len - 1) % len,
            None if step > 0 => 0,
            None => len - 1,
        };

        self.query.group_by = GROUPS[next].to_string();
        self.reset_refresh();
    }

    fn move_selection(&mut self, step: isize) {
        let len = match self.report.as_ref() {
            Some(report) if self.detail => report.events.len(),
            Some(report) => report.groups.len(),
            None => 0,
        };
        if len == 0 {
            self.selected = 0;
            return;
        }

        let current = self.selected.min(len - 1);
        self.selected = if step < 0 {
            current.saturating_sub(1)
        } else {
            (current + 1).min(len - 1)
        };
    }

    fn enter(&mut self) {
        if self.detail {
            return;
        }

        let Some(key) = self.selected_key() else {
            return;
        };
        let group = self.query.group_by.clone();
        if !self.apply_filter(&group, &key) {
            return;
        }

        let next_group = match group.as_str() {
            "run" | "session" => "run",
            _ => "session",
        };
        self.query.group_by = next_group.to_string();
        self.query.offset = 0;
        self.selected = 0;
        self.detail = group == "run";
        self.error = None;
        self.refresh();
    }

    fn apply_filter(&mut self, group: &str, key: &str) -> bool {
        match group {
            "harness" => self.query.harness = Some(key.to_string()),
            "workspace" => {
                self.query.workspace_id = Some(key.to_string());
            }
            "session" => {
                self.query.session_id = Some(key.to_string());
            }
            "provider" => self.query.provider = Some(key.to_string()),
            "model" => self.query.model = Some(key.to_string()),
            "effort" => self.query.effort = Some(key.to_string()),
            "machine" => self.query.machine = Some(key.to_string()),
            "status" => self.query.status = Some(key.to_string()),
            "run" => self.query.run_id = Some(key.to_string()),
            "delegated" => {
                let delegated = match key.to_ascii_lowercase().as_str() {
                    "true" | "delegated" | "yes" | "1" => true,
                    "false" | "direct" | "no" | "0" => false,
                    _ => return false,
                };
                self.query.delegated = Some(delegated);
            }
            "day" | "hour" => {
                let Ok(start) = key.parse::<i64>() else {
                    return false;
                };
                let width = if group == "day" {
                    86_400_000_i64
                } else {
                    3_600_000_i64
                };
                let end = start.saturating_add(width);
                let (old_start, old_end) = (self.query.from_ms, self.query.to_ms);
                if old_end > old_start {
                    let from = old_start.max(start);
                    let to = old_end.min(end);
                    if to > from {
                        self.query.from_ms = from;
                        self.query.to_ms = to;
                    } else {
                        self.query.from_ms = start;
                        self.query.to_ms = end;
                    }
                } else {
                    self.query.from_ms = start;
                    self.query.to_ms = end;
                }
            }
            _ => return false,
        }
        true
    }

    fn scope_session(&mut self) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.query.session_id = Some(session);
        self.query.workspace_id = None;
        self.reset_refresh();
    }

    fn scope_workspace(&mut self) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        self.query.workspace_id = Some(workspace);
        self.query.session_id = None;
        self.reset_refresh();
    }

    fn all_scopes(&mut self) {
        self.clear_filters();
        if self.set_period(self.period.clone(), self.zone) {
            self.reset_refresh();
        }
    }

    fn page(&mut self, direction: isize) {
        self.dashboard = false;
        let page = self.query.limit;
        if page == 0 {
            return;
        }

        if direction < 0 {
            if self.query.offset == 0 {
                return;
            }
            self.query.offset = self.query.offset.saturating_sub(page);
            self.refresh();
        } else if self.report.as_ref().map_or(false, |report| report.more) {
            self.query.offset = self.query.offset.saturating_add(page);
            self.refresh();
        }
    }

    fn escape(&mut self) -> bool {
        let filtered = self.has_filters();
        if filtered {
            self.clear_filters();
        }

        let before = (self.query.from_ms, self.query.to_ms);
        let restored = if self.period.is_empty() {
            false
        } else {
            self.set_period(self.period.clone(), self.zone)
        };
        let bounds_changed = restored && before != (self.query.from_ms, self.query.to_ms);

        if filtered || bounds_changed {
            self.query.offset = 0;
            self.selected = 0;
            self.detail = false;
            self.error = None;
            self.refresh();
            false
        } else {
            true
        }
    }

    fn has_filters(&self) -> bool {
        self.detail
            || self.query.session_id.is_some()
            || self.query.workspace_id.is_some()
            || self.query.machine.is_some()
            || self.query.harness.is_some()
            || self.query.provider.is_some()
            || self.query.model.is_some()
            || self.query.effort.is_some()
            || self.query.status.is_some()
            || self.query.run_id.is_some()
            || self.query.delegated.is_some()
    }

    fn clear_filters(&mut self) {
        self.detail = false;
        self.query.session_id = None;
        self.query.workspace_id = None;
        self.query.machine = None;
        self.query.harness = None;
        self.query.provider = None;
        self.query.model = None;
        self.query.effort = None;
        self.query.status = None;
        self.query.run_id = None;
        self.query.delegated = None;
    }

    fn reset_position(&mut self) {
        self.query.offset = 0;
        self.selected = 0;
        self.detail = false;
    }

    fn reset_refresh(&mut self) {
        self.reset_position();
        self.error = None;
        self.refresh();
    }

    fn selected_key(&self) -> Option<String> {
        let report = self.report.as_ref()?;
        report
            .groups
            .get(self.selected)
            .map(|group| group.key.clone())
    }
}

pub(super) fn privacy_settings(value: &str) -> Result<UsageSettings, String> {
    if value == "ERASE" {
        return Ok(UsageSettings {
            enabled: false,
            retention_days: 1,
        });
    }

    match value.parse::<u32>() {
        Ok(days) if (1..=365).contains(&days) => Ok(UsageSettings {
            enabled: true,
            retention_days: days,
        }),
        _ => Err("retention days must be 1..365 or ERASE".to_string()),
    }
}

fn valid_custom(value: &str) -> bool {
    let Some((start, end)) = value.split_once("..") else {
        return false;
    };
    start <= end && valid_date(start) && valid_date(end)
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }

    let mut year = 0_u32;
    for &byte in &bytes[0..4] {
        if !byte.is_ascii_digit() {
            return false;
        }
        year = year * 10 + u32::from(byte - b'0');
    }

    let mut month = 0_u32;
    for &byte in &bytes[5..7] {
        if !byte.is_ascii_digit() {
            return false;
        }
        month = month * 10 + u32::from(byte - b'0');
    }

    let mut day = 0_u32;
    for &byte in &bytes[8..10] {
        if !byte.is_ascii_digit() {
            return false;
        }
        day = day * 10 + u32::from(byte - b'0');
    }

    if year == 0 || !(1..=12).contains(&month) {
        return false;
    }

    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };

    (1..=max_day).contains(&day)
}
