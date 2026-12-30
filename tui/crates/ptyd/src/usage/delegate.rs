//! Delegate's isolated OpenCode sessions disappear after the job. Their final
//! metadata is authoritative. Only explicitly selected numeric fields and
//! catalog keys cross this boundary. In particular, repo and pid are not links.
use chrono::NaiveDate;
use serde_json::Value;
use session_core::usage::UsageEvent;

pub fn valid_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 26
        && b[8] == b'-'
        && b[15] == b'-'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
        && b[16..]
            .iter()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn provenance(row: &Value) -> Option<&str> {
    let tag = row.get("cost_source")?.as_str()?;
    match tag {
        "OpenCode Console" | "OpenCode" | "no request" => Some(tag),
        _ => {
            let date = tag.strip_prefix("estimate ")?;
            (date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()).then_some(tag)
        }
    }
}

/// Reported and estimated USD micros, respectively. Keep a reported zero.
pub fn costs(row: &Value) -> (Option<u64>, Option<u64>) {
    let amount = row.get("usd").and_then(Value::as_f64).and_then(|usd| {
        let micros = (usd * 1_000_000.0).round();
        (usd >= 0.0 && micros <= 9_007_199_254_740_991.0).then_some(micros as u64)
    });
    match provenance(row) {
        Some("OpenCode Console" | "OpenCode") => (amount, None),
        Some(tag) if tag.starts_with("estimate ") => (None, amount),
        _ => (None, None),
    }
}

fn catalog(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
        })
        .map(str::to_owned)
}

fn milliseconds(value: &Value) -> Option<u64> {
    let ms = (value.as_f64()? * 1000.0).round();
    (0.0..=9_007_199_254_740_991.0)
        .contains(&ms)
        .then_some(ms as u64)
}

pub fn parse(row: &Value, machine: &str) -> Option<UsageEvent> {
    let id = row["id"].as_str().filter(|s| valid_id(s))?;
    let task = row["retry_of"]
        .as_str()
        .filter(|s| valid_id(s))
        .unwrap_or(id);
    let status = match row["status"].as_str()? {
        "completed" => "succeeded",
        "failed" | "timeout" | "blocked" => "failed",
        "cancelled" => "cancelled",
        "starting" | "running" => "running",
        _ => "unknown",
    };
    let actual = &row["actual"];
    let (reported_usd_micros, estimated_usd_micros) = costs(row);
    let cached = row["cached"].as_u64();
    let cache_write = row["cache_write"].as_u64();
    let reasoning = row["reasoning"].as_u64();
    // OpenCode's buckets are disjoint. Unlike Codex, its output excludes
    // reasoning and its input excludes cached and cache-written tokens.
    let input = row["input"]
        .as_u64()
        .and_then(|n| n.checked_add(cached.unwrap_or(0)))
        .and_then(|n| n.checked_add(cache_write.unwrap_or(0)));
    let output = row["output"]
        .as_u64()
        .and_then(|n| n.checked_add(reasoning.unwrap_or(0)));
    Some(UsageEvent {
        id: id.into(),
        run_id: id.into(),
        task_id: Some(task.into()),
        source: "delegate".into(),
        machine: machine.into(),
        harness: "opencode".into(),
        delegated: true,
        provider: catalog(&actual["providerID"]),
        model: catalog(&actual["id"]),
        effort: catalog(&actual["variant"]),
        status: status.into(),
        at_ms: milliseconds(&row["started"])? as i64,
        duration_ms: milliseconds(&row["seconds"]),
        requests: row["attempted"].as_bool().map(u64::from),
        retry: u32::try_from(row["retry_count"].as_u64().unwrap_or(0)).ok()?,
        input,
        cached,
        cache_write,
        output,
        reasoning,
        reported_usd_micros,
        estimated_usd_micros,
        cost_source: provenance(row).map(str::to_owned),
        ..UsageEvent::default()
    })
}
