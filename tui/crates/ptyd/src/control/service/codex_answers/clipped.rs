//! Guarded recovery for a long Codex picker draft whose initial automatic
//! paste completed, but whose Enter was withheld because the input field
//! displayed only an internally scrolled suffix.

use super::*;

/// Only a substantial suffix of the intended answer is evidence that the
/// complete fresh paste is present instead of a short stale fragment.
const MIN_CLIPPED_SUFFIX_CHARS: usize = 48;

/// A substantial prefix/suffix overlap covers the whole intended answer and
/// prevents a still-clipped gap from being accepted as a reconstruction.
const MIN_CLIPPED_OVERLAP_CHARS: usize = 24;

/// Navigation is allowed only after the same verified window was observed
/// several times in succession.
const CLIPPED_STABLE_READS: usize = 3;

fn clipped_refused(reason: &'static str) -> ApiError {
    crate::log_info!("codex clipped recovery refused: {}", reason);
    ApiError::new(ErrorCode::NotTaken, reason)
}

fn char_boundaries(text: &str) -> Vec<usize> {
    let mut boundaries = Vec::with_capacity(text.len() + 1);
    boundaries.extend(text.char_indices().map(|(index, _)| index));
    boundaries.push(text.len());
    boundaries
}

/// Prefix plus suffix has a unique reconstruction only when exactly one
/// substantial overlap matches. Repeated text creates multiple candidates.
fn unique_clipped_overlap(prefix: &str, tail: &str, expected: usize) -> bool {
    let prefix_boundaries = char_boundaries(prefix);
    let tail_boundaries = char_boundaries(tail);
    let prefix_count = prefix_boundaries.len() - 1;
    let tail_count = tail_boundaries.len() - 1;
    let max_overlap = prefix_count.min(tail_count);
    let mut found = None;
    for overlap in MIN_CLIPPED_OVERLAP_CHARS..=max_overlap {
        let left = &prefix[prefix_boundaries[prefix_count - overlap]..];
        let right = &tail[..tail_boundaries[overlap]];
        if left == right {
            if found.is_some() {
                return false;
            }
            found = Some(overlap);
        }
    }
    found == Some(expected)
}

impl Inner {
    fn clipped_pending(&self, id: &SessionId, terminal: TerminalId, item: &Selection) -> bool {
        let state = self.lock();
        let Some(live) = state.live.get(id) else {
            return false;
        };
        if live.terminal != terminal {
            return false;
        }
        if live
            .queued_answers
            .iter()
            .chain(live.questions.codex_answers())
            .any(|queued| queued.call_id == item.call_id && queued.index == item.index)
        {
            return false;
        }
        let pending = live.open_questions(false);
        pending.iter().filter(|open| matches(item, open)).count() == 1
    }

    fn clipped_ready(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        foreground: &str,
    ) -> Result<(), ApiError> {
        if !self.clipped_pending(id, terminal, item) {
            return Err(clipped_refused(
                "the Codex clipped answer is no longer pending",
            ));
        }
        if !self.same_codex(terminal, foreground) {
            return Err(clipped_refused(
                "the Codex clipped answer changed foreground",
            ));
        }
        Ok(())
    }

    fn clipped_screen(&self, terminal: TerminalId) -> Result<String, ApiError> {
        self.host
            .read(terminal, ReadSource::Visible, None, TextFormat::Text)
            .map(|read| read.text)
            .map_err(|_| clipped_refused("the Codex clipped answer could not be read"))
    }

    fn clipped_send(
        &self,
        terminal: TerminalId,
        key: &str,
        quiet: Duration,
    ) -> Result<(), ApiError> {
        self.host
            .send_keys_when_quiet(terminal, &[key.to_owned()], None, quiet)
            .map(|_| ())
            .map_err(|_| clipped_refused("the Codex clipped answer could not send a checked key"))
    }

    pub(super) fn confirm_clipped(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        foreground: &str,
        quiet: Duration,
        extract: impl Fn(&str) -> Option<String>,
    ) -> Result<(), ApiError> {
        let answer = compact(&item.answer);
        let answer_count = answer.chars().count();
        if answer_count <= MIN_CLIPPED_SUFFIX_CHARS {
            return Err(clipped_refused(
                "the Codex clipped answer is too short to recover",
            ));
        }

        let deadline = Instant::now() + PICKER_WAIT;
        let mut previous = String::new();
        let mut stable = 0usize;
        let mut tail = None;
        while Instant::now() < deadline {
            self.clipped_ready(id, terminal, item, foreground)?;
            let screen = self.clipped_screen(terminal)?;
            if let Some(visible) = extract(&screen).filter(|visible| {
                let count = visible.chars().count();
                let visible = visible.as_str();
                !visible.is_empty()
                    && visible != "Other"
                    && count >= MIN_CLIPPED_SUFFIX_CHARS
                    && count < answer_count
                    && answer.ends_with(visible)
            }) {
                if previous.as_str() == visible.as_str() {
                    stable += 1;
                    if stable >= CLIPPED_STABLE_READS {
                        tail = Some(visible);
                        break;
                    }
                } else {
                    previous = visible;
                    stable = 1;
                }
            } else {
                previous.clear();
                stable = 0;
            }
            std::thread::sleep(POLL);
        }
        let Some(tail) = tail else {
            return Err(clipped_refused(
                "the Codex clipped answer did not show a stable proper suffix",
            ));
        };

        // Recheck the exact picker window and guards immediately before the
        // guarded, quiet-gated Home key.
        self.clipped_ready(id, terminal, item, foreground)?;
        let screen = self.clipped_screen(terminal)?;
        if extract(&screen).as_deref() != Some(tail.as_str()) {
            return Err(clipped_refused(
                "the Codex clipped answer changed before scrolling home",
            ));
        }
        self.clipped_ready(id, terminal, item, foreground)?;
        self.clipped_send(terminal, "home", quiet)?;

        let deadline = Instant::now() + PICKER_WAIT;
        previous.clear();
        stable = 0;
        let mut prefix = None;
        while Instant::now() < deadline {
            self.clipped_ready(id, terminal, item, foreground)?;
            let screen = self.clipped_screen(terminal)?;
            if let Some(visible) = extract(&screen).filter(|visible| {
                let count = visible.chars().count();
                let visible = visible.as_str();
                !visible.is_empty()
                    && visible != "Other"
                    && visible != tail.as_str()
                    && count < answer_count
                    && answer.starts_with(visible)
            }) {
                if previous.as_str() == visible.as_str() {
                    stable += 1;
                    if stable >= CLIPPED_STABLE_READS {
                        prefix = Some(visible);
                        break;
                    }
                } else {
                    previous = visible;
                    stable = 1;
                }
            } else {
                previous.clear();
                stable = 0;
            }
            std::thread::sleep(POLL);
        }
        let Some(prefix) = prefix else {
            return Err(clipped_refused(
                "the Codex clipped answer did not show a stable exact prefix",
            ));
        };

        let prefix_chars = prefix.chars().count();
        let tail_chars = tail.chars().count();
        let Some(overlap) = prefix_chars
            .checked_add(tail_chars)
            .and_then(|covered| covered.checked_sub(answer_count))
        else {
            return Err(clipped_refused(
                "the Codex clipped answer leaves an unseen gap",
            ));
        };
        if overlap < MIN_CLIPPED_OVERLAP_CHARS || prefix.as_str() == tail.as_str() {
            return Err(clipped_refused(
                "the Codex clipped answer does not overlap enough",
            ));
        }
        if !answer.starts_with(prefix.as_str())
            || !answer.ends_with(tail.as_str())
            || !unique_clipped_overlap(&prefix, &tail, overlap)
        {
            return Err(clipped_refused(
                "the Codex clipped answer has no unique full reconstruction",
            ));
        }

        // The End key is sent only after the Home window still verifies.
        self.clipped_ready(id, terminal, item, foreground)?;
        let screen = self.clipped_screen(terminal)?;
        if extract(&screen).as_deref() != Some(prefix.as_str()) {
            return Err(clipped_refused(
                "the Codex clipped answer changed at its prefix",
            ));
        }
        self.clipped_ready(id, terminal, item, foreground)?;
        self.clipped_send(terminal, "end", quiet)?;

        let deadline = Instant::now() + PICKER_WAIT;
        stable = 0;
        let mut restored = false;
        while Instant::now() < deadline {
            self.clipped_ready(id, terminal, item, foreground)?;
            let screen = self.clipped_screen(terminal)?;
            if extract(&screen).as_deref() == Some(tail.as_str()) {
                stable += 1;
                if stable >= CLIPPED_STABLE_READS {
                    restored = true;
                    break;
                }
            } else {
                stable = 0;
            }
            std::thread::sleep(POLL);
        }
        if !restored {
            return Err(clipped_refused(
                "the Codex clipped answer did not restore its exact suffix",
            ));
        }

        // Enter is sent exactly once, only after the identical End window
        // has been verified again. The post-Enter check uses that same
        // window; confirm_picker owns confirmation and its single safe retry.
        self.clipped_ready(id, terminal, item, foreground)?;
        let screen = self.clipped_screen(terminal)?;
        if extract(&screen).as_deref() != Some(tail.as_str()) {
            return Err(clipped_refused(
                "the Codex clipped answer changed before confirmation",
            ));
        }
        self.clipped_ready(id, terminal, item, foreground)?;
        self.clipped_send(terminal, "enter", quiet)?;
        self.confirm_picker(id, terminal, item, foreground, quiet, |screen| {
            extract(screen).is_some_and(|visible| visible.as_str() == tail.as_str())
        })
    }
}
