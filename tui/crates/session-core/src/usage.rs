use serde::{Deserialize, Serialize};

pub mod report;

fn is_false(value: &bool) -> bool {
    !*value
}

/// One normalized usage event.
///
/// Contains only opaque identifiers and safe catalog values, never raw content,
/// prompts, outputs, or labels. `None` means an unknown metric.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub id: String,
    pub source: String,
    pub machine: String,
    pub harness: String,
    pub run_id: String,
    pub status: String,
    pub at_ms: i64,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub parent_run_id: Option<String>,
    pub task_id: Option<String>,
    pub cost_source: Option<String>,
    pub delegated: bool,
    /// Normalized input tokens, including cache reads and cache writes.
    pub input: Option<u64>,
    /// Cache-read tokens included in `input`.
    pub cached: Option<u64>,
    /// Normalized output tokens, including reasoning.
    pub output: Option<u64>,
    /// Reasoning tokens included in `output`.
    pub reasoning: Option<u64>,
    /// Cache-write tokens included in `input`.
    pub cache_write: Option<u64>,
    pub requests: Option<u64>,
    pub duration_ms: Option<u64>,
    /// Provider-reported USD micros; never derived from subscription state.
    pub reported_usd_micros: Option<u64>,
    pub estimated_usd_micros: Option<u64>,
    /// Estimated credits, separate from monetary cost.
    pub estimated_credit_micros: Option<u64>,
    /// Whether the event was covered by a subscription; never converted into cost.
    pub subscription: Option<bool>,
    pub retry: u32,
}

/// Filters for a usage query.
///
/// Bounds are half-open UTC: `from_ms` is inclusive and `to_ms` is exclusive.
/// Optional string filters use `(unknown)` to match null values.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    /// UTC offset in minutes used for time bucketing.
    pub offset_minutes: i32,
    pub group_by: String,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub machine: Option<String>,
    pub harness: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub status: Option<String>,
    pub run_id: Option<String>,
    pub delegated: Option<bool>,
    /// Number of matching records to skip.
    pub offset: u32,
    /// Maximum number of events to return.
    pub limit: u32,
    /// Whether to include per-model, per-harness, and per-session breakdowns.
    #[serde(default, skip_serializing_if = "is_false")]
    pub breakdowns: bool,
}

/// Aggregated usage metrics and known counts.
///
/// Nullable metrics are `None` when unknown. Subscription usage remains separate
/// from monetary cost. Existing cost and credit totals include paid failures;
/// `reported_success_micros` and `estimated_success_micros` cover successful
/// logical tasks including earlier failed attempts.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTotals {
    /// Normalized input tokens, including cache reads and cache writes.
    pub input: Option<u64>,
    /// Cache-read tokens included in `input`.
    pub cached: Option<u64>,
    /// Normalized output tokens, including reasoning.
    pub output: Option<u64>,
    /// Reasoning tokens included in `output`.
    pub reasoning: Option<u64>,
    /// Cache-write tokens included in `input`.
    pub cache_write: Option<u64>,
    pub requests: Option<u64>,
    pub duration_ms: Option<u64>,
    /// Provider-reported USD micros across all events, including failures.
    pub reported_usd_micros: Option<u64>,
    /// Estimated USD micros across all events, including failures.
    pub estimated_usd_micros: Option<u64>,
    /// Estimated credits across all events, including failures; not monetary cost.
    pub estimated_credit_micros: Option<u64>,
    /// Provider-reported USD micros for successful logical tasks, including failed attempts.
    pub reported_success_micros: Option<u64>,
    /// Estimated USD micros for successful logical tasks, including failed attempts.
    pub estimated_success_micros: Option<u64>,
    /// Count of events whose cost is unknown.
    pub unknown_costs: u64,
    /// Count of subscription-covered events.
    pub subscriptions: u64,
    /// Count of events with provider-reported cost.
    pub reported_events: u64,
    /// Count of events with estimated cost.
    pub estimated_events: u64,
    pub events: u64,
    /// Number of logical tasks.
    pub tasks: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub retries: u64,
}

/// Totals for one group key.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageGroup {
    pub key: String,
    pub totals: UsageTotals,
}

/// Per-dimension usage groups for a report.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBreakdowns {
    pub model: Vec<UsageGroup>,
    pub harness: Vec<UsageGroup>,
    pub session: Vec<UsageGroup>,
}

/// Paged usage report.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    pub totals: UsageTotals,
    /// Totals for direct, non-delegated events.
    pub direct: UsageTotals,
    /// Totals for delegated events.
    pub delegated: UsageTotals,
    pub groups: Vec<UsageGroup>,
    /// Optional per-model, per-harness, and per-session breakdowns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdowns: Option<UsageBreakdowns>,
    pub events: Vec<UsageEvent>,
    pub more: bool,
    pub partial: bool,
    pub updated_ms: i64,
    /// Covered sources or time windows.
    pub coverage: Vec<String>,
    pub enabled: bool,
    pub retention_days: u32,
}

/// Usage collection settings.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSettings {
    pub enabled: bool,
    pub retention_days: u32,
}
