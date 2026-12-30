use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Counters {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub reasoning: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Meter {
    last: Counters,
    at_ms: Option<i64>,
}

impl Meter {
    pub fn observe(&mut self, at_ms: i64, totals: Counters, reset: bool) -> Option<Counters> {
        if totals.cached > totals.input || totals.reasoning > totals.output {
            return None;
        }
        if matches!(self.at_ms, Some(previous) if at_ms < previous) {
            return None;
        }

        let regressed = totals.input < self.last.input
            || totals.cached < self.last.cached
            || totals.output < self.last.output
            || totals.reasoning < self.last.reasoning;
        if regressed && !reset {
            return None;
        }

        if !regressed && totals == self.last {
            return None;
        }

        let delta = if regressed {
            totals.clone()
        } else {
            Counters {
                input: totals.input - self.last.input,
                cached: totals.cached - self.last.cached,
                output: totals.output - self.last.output,
                reasoning: totals.reasoning - self.last.reasoning,
            }
        };
        if delta.cached > delta.input || delta.reasoning > delta.output {
            return None;
        }
        self.last = totals;
        self.at_ms = Some(at_ms);
        Some(delta)
    }
}
