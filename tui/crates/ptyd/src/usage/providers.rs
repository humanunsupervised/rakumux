use chrono::DateTime;
use serde_json::Value;
use session_core::usage::UsageEvent;

const MAX_SLUG: usize = 128;
const MAX_ID: usize = 256;

fn safe_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'/' | b'-')
        })
}

fn required_string(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?;
    if safe_text(text, max) {
        Some(text.to_owned())
    } else {
        None
    }
}

fn required_id(primary: Option<&Value>, fallback: Option<&Value>) -> Option<String> {
    let value = match primary {
        Some(value) if !value.is_null() => value,
        _ => fallback?,
    };
    let text = value.as_str()?;
    if safe_text(text, MAX_ID) {
        Some(text.to_owned())
    } else {
        None
    }
}

fn optional_slug(object: &Value, key: &str) -> Result<Option<String>, ()> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if safe_text(text, MAX_SLUG) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

fn optional_id(object: &Value, keys: &[&str]) -> Result<Option<String>, ()> {
    for key in keys {
        match object.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if safe_text(text, MAX_ID) => return Ok(Some(text.clone())),
            Some(_) => return Err(()),
        }
    }
    Ok(None)
}

fn parse_timestamp(row: &Value, harness: &str) -> Option<i64> {
    if let Some(value) = row.get("timestamp") {
        if !value.is_null() {
            return match value {
                Value::String(text) => DateTime::parse_from_rfc3339(text)
                    .ok()
                    .map(|parsed| parsed.timestamp_millis()),
                Value::Number(number) => number.as_i64(),
                _ => None,
            };
        }
    }
    if harness == "opencode" {
        return row.pointer("/time/created").and_then(Value::as_i64);
    }
    None
}

fn add(total: &mut Option<u64>, value: Option<u64>) {
    if let Some(value) = value {
        *total = Some(match *total {
            Some(current) => current.saturating_add(value),
            None => value,
        });
    }
}

fn sum_fields(object: &Value, keys: &[&str]) -> Option<u64> {
    let mut total = None;
    for key in keys {
        add(&mut total, object.get(*key).and_then(Value::as_u64));
    }
    total
}

fn cost_micros(value: Option<&Value>) -> Option<u64> {
    let usd = value?.as_f64()?;
    if !usd.is_finite() || usd <= 0.0 {
        return None;
    }
    let micros = (usd * 1_000_000.0).round();
    if !micros.is_finite() || micros < 1.0 || micros >= u64::MAX as f64 {
        return None;
    }
    Some(micros as u64)
}

fn failure_word(value: &str) -> bool {
    [
        "error",
        "failed",
        "failure",
        "aborted",
        "cancelled",
        "canceled",
        "timeout",
    ]
    .iter()
    .any(|word| value.eq_ignore_ascii_case(word))
}

fn truthy_marker(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.trim().is_empty(),
        Value::Number(number) => number.as_f64().map_or(false, |number| number != 0.0),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    }
}

fn is_failed(row: &Value, message: Option<&Value>) -> bool {
    for object in [Some(row), message] {
        let Some(object) = object else {
            continue;
        };
        for key in ["error", "errorMessage"] {
            if object.get(key).map_or(false, truthy_marker) {
                return true;
            }
        }
        for key in ["isApiErrorMessage", "isError", "is_error"] {
            if object.get(key).and_then(Value::as_bool) == Some(true) {
                return true;
            }
        }
        for key in [
            "status",
            "stopReason",
            "stop_reason",
            "finish",
            "finishReason",
            "finish_reason",
        ] {
            if let Some(text) = object.get(key).and_then(Value::as_str) {
                if failure_word(text) {
                    return true;
                }
            }
        }
    }
    false
}

struct Parts {
    message_id: String,
    parent: Option<String>,
    at_ms: i64,
    provider: Option<String>,
    model: Option<String>,
    failed: bool,
    input: Option<u64>,
    cached: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cache_write: Option<u64>,
    estimated_usd_micros: Option<u64>,
}

fn make_event(harness: &str, conversation: &str, machine: &str, parts: Parts) -> UsageEvent {
    let run_id = format!("{conversation}:{}", parts.message_id);
    let task_id = parts.parent.unwrap_or_else(|| run_id.clone());
    let cost_source = parts.estimated_usd_micros.map(|_| "estimate".to_owned());

    UsageEvent {
        id: run_id.clone(),
        source: harness.to_owned(),
        machine: machine.to_owned(),
        harness: harness.to_owned(),
        run_id,
        status: if parts.failed { "failed" } else { "succeeded" }.to_owned(),
        at_ms: parts.at_ms,
        session_id: Some(conversation.to_owned()),
        workspace_id: None,
        provider: parts.provider,
        model: parts.model,
        effort: None,
        parent_run_id: None,
        task_id: Some(task_id),
        cost_source,
        delegated: false,
        input: parts.input,
        cached: parts.cached,
        output: parts.output,
        reasoning: parts.reasoning,
        cache_write: parts.cache_write,
        requests: Some(1),
        duration_ms: None,
        reported_usd_micros: None,
        estimated_usd_micros: parts.estimated_usd_micros,
        estimated_credit_micros: None,
        subscription: None,
        retry: 0,
    }
}

fn parse_claude_code(row: &Value) -> Option<Parts> {
    let message = row.get("message")?;
    let row_type = row.get("type").and_then(Value::as_str);
    let role = message.get("role").and_then(Value::as_str);

    if row_type.is_some() && row_type != Some("assistant") {
        return None;
    }
    if role.is_some() && role != Some("assistant") {
        return None;
    }
    if row_type != Some("assistant") && role != Some("assistant") {
        return None;
    }

    let message_id = required_string(message.get("id"), MAX_ID)?;
    let parent = optional_id(row, &["parentID", "parentId"]).ok()?;
    let model = optional_slug(message, "model").ok()?;

    let (input, cached, output, cache_write) = match message.get("usage") {
        Some(usage) => (
            sum_fields(
                usage,
                &[
                    "input_tokens",
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                ],
            ),
            usage.get("cache_read_input_tokens").and_then(Value::as_u64),
            usage.get("output_tokens").and_then(Value::as_u64),
            usage
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64),
        ),
        None => (None, None, None, None),
    };

    Some(Parts {
        message_id,
        parent,
        at_ms: 0,
        provider: None,
        model,
        failed: is_failed(row, Some(message)),
        input,
        cached,
        output,
        reasoning: None,
        cache_write,
        estimated_usd_micros: None,
    })
}

fn parse_pi(row: &Value) -> Option<Parts> {
    let message = row.get("message")?;
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }

    let message_id = required_id(message.get("id"), row.get("id"))?;
    let parent = optional_id(row, &["parentID", "parentId"]).ok()?;
    let model = optional_slug(message, "model").ok()?;
    let provider = optional_slug(message, "provider").ok()?;

    let usage = message.get("usage");
    let (input, cached, output, cache_write) = match usage {
        Some(usage) => (
            sum_fields(usage, &["input", "cacheRead", "cacheWrite"]),
            usage.get("cacheRead").and_then(Value::as_u64),
            usage.get("output").and_then(Value::as_u64),
            usage.get("cacheWrite").and_then(Value::as_u64),
        ),
        None => (None, None, None, None),
    };
    let estimated_usd_micros = usage
        .and_then(|usage| usage.get("cost"))
        .and_then(|cost| cost.get("total"))
        .and_then(|total| cost_micros(Some(total)));

    Some(Parts {
        message_id,
        parent,
        at_ms: 0,
        provider,
        model,
        failed: is_failed(row, Some(message)),
        input,
        cached,
        output,
        reasoning: None,
        cache_write,
        estimated_usd_micros,
    })
}

fn parse_opencode(row: &Value) -> Option<Parts> {
    if row.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }

    let message_id = required_string(row.get("id"), MAX_ID)?;
    let parent = optional_id(row, &["parentID", "parentId"]).ok()?;
    let model = optional_slug(row, "modelID").ok()?;
    let provider = optional_slug(row, "providerID").ok()?;

    let mut input = None;
    let mut cached = None;
    let mut cache_write = None;
    let mut output = None;
    let mut reasoning = None;

    if let Some(tokens) = row.get("tokens") {
        add(&mut input, tokens.get("input").and_then(Value::as_u64));
        if let Some(cache) = tokens.get("cache") {
            let read = cache.get("read").and_then(Value::as_u64);
            let write = cache.get("write").and_then(Value::as_u64);
            add(&mut input, read);
            add(&mut input, write);
            cached = read;
            cache_write = write;
        }
        reasoning = tokens.get("reasoning").and_then(Value::as_u64);
        add(&mut output, tokens.get("output").and_then(Value::as_u64));
        add(&mut output, reasoning);
    }

    let estimated_usd_micros = cost_micros(row.get("cost"));

    Some(Parts {
        message_id,
        parent,
        at_ms: 0,
        provider,
        model,
        failed: is_failed(row, None),
        input,
        cached,
        output,
        reasoning,
        cache_write,
        estimated_usd_micros,
    })
}

pub fn parse(row: &Value, harness: &str, conversation: &str, machine: &str) -> Option<UsageEvent> {
    if !matches!(harness, "claude-code" | "pi" | "opencode") {
        return None;
    }
    if !safe_text(conversation, MAX_ID) || !safe_text(machine, MAX_ID) {
        return None;
    }

    let at_ms = parse_timestamp(row, harness)?;
    let mut parts = match harness {
        "claude-code" => parse_claude_code(row)?,
        "pi" => parse_pi(row)?,
        "opencode" => parse_opencode(row)?,
        _ => return None,
    };
    parts.at_ms = at_ms;

    Some(make_event(harness, conversation, machine, parts))
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::json;

    #[test]
    fn parses_claude_code_with_microsecond_rfc3339() {
        let row = json!({
            "type": "assistant",
            "timestamp": "1970-01-01T00:00:01.123456Z",
            "message": {
                "id": "Msg_AbC-1",
                "role": "assistant",
                "model": "Claude/Model-X",
                "usage": {
                    "input_tokens": 10,
                    "output_tokens": 20,
                    "cache_creation_input_tokens": 30,
                    "cache_read_input_tokens": 40
                }
            }
        });

        let event = parse(&row, "claude-code", "Conv_A", "HostCase").unwrap();
        assert_eq!(event.id, "Conv_A:Msg_AbC-1");
        assert_eq!(event.run_id, "Conv_A:Msg_AbC-1");
        assert_eq!(event.task_id.as_deref(), Some("Conv_A:Msg_AbC-1"));
        assert_eq!(event.session_id.as_deref(), Some("Conv_A"));
        assert_eq!(event.source, "claude-code");
        assert_eq!(event.harness, "claude-code");
        assert_eq!(event.machine, "HostCase");
        assert_eq!(event.model.as_deref(), Some("Claude/Model-X"));
        assert_eq!(event.provider, None);
        assert_eq!(event.input, Some(80));
        assert_eq!(event.cached, Some(40));
        assert_eq!(event.cache_write, Some(30));
        assert_eq!(event.output, Some(20));
        assert_eq!(event.reasoning, None);
        assert_eq!(event.requests, Some(1));
        assert_eq!(event.at_ms, 1123);
        assert_eq!(event.status, "succeeded");
        assert_eq!(event.cost_source, None);
        assert_eq!(event.reported_usd_micros, None);
        assert_eq!(event.estimated_usd_micros, None);
    }

    #[test]
    fn parses_pi_with_nested_id_parent_and_cost() {
        let row = json!({
            "type": "message",
            "id": "top_1",
            "parentId": "Parent_9",
            "timestamp": 1_700_000_000_123_i64,
            "message": {
                "id": "Nested_1",
                "role": "assistant",
                "model": "Model/Case",
                "provider": "ProviderCase",
                "usage": {
                    "input": 5,
                    "output": 7,
                    "cacheRead": 3,
                    "cacheWrite": 2,
                    "cost": {"total": 0.012345}
                }
            }
        });

        let event = parse(&row, "pi", "conv_pi", "MachinePi").unwrap();
        assert_eq!(event.id, "conv_pi:Nested_1");
        assert_eq!(event.run_id, "conv_pi:Nested_1");
        assert_eq!(event.task_id.as_deref(), Some("Parent_9"));
        assert_eq!(event.source, "pi");
        assert_eq!(event.harness, "pi");
        assert_eq!(event.machine, "MachinePi");
        assert_eq!(event.model.as_deref(), Some("Model/Case"));
        assert_eq!(event.provider.as_deref(), Some("ProviderCase"));
        assert_eq!(event.input, Some(10));
        assert_eq!(event.cached, Some(3));
        assert_eq!(event.cache_write, Some(2));
        assert_eq!(event.output, Some(7));
        assert_eq!(event.reasoning, None);
        assert_eq!(event.estimated_usd_micros, Some(12_345));
        assert_eq!(event.cost_source.as_deref(), Some("estimate"));
        assert_eq!(event.at_ms, 1_700_000_000_123);
        assert_eq!(event.status, "succeeded");
    }

    #[test]
    fn parses_opencode_with_reasoning_and_estimate() {
        let row = json!({
            "role": "assistant",
            "id": "msg_OC-1",
            "parentID": "parent_OC",
            "modelID": "Gpt/Codex",
            "providerID": "OpenAI",
            "time": {"created": 1_700_000_000_999_i64},
            "tokens": {
                "input": 100,
                "output": 20,
                "reasoning": 5,
                "cache": {"read": 10, "write": 3}
            },
            "cost": 0.001234
        });

        let event = parse(&row, "opencode", "conv_oc", "MachineOC").unwrap();
        assert_eq!(event.id, "conv_oc:msg_OC-1");
        assert_eq!(event.run_id, "conv_oc:msg_OC-1");
        assert_eq!(event.task_id.as_deref(), Some("parent_OC"));
        assert_eq!(event.source, "opencode");
        assert_eq!(event.harness, "opencode");
        assert_eq!(event.machine, "MachineOC");
        assert_eq!(event.model.as_deref(), Some("Gpt/Codex"));
        assert_eq!(event.provider.as_deref(), Some("OpenAI"));
        assert_eq!(event.input, Some(113));
        assert_eq!(event.cached, Some(10));
        assert_eq!(event.cache_write, Some(3));
        assert_eq!(event.output, Some(25));
        assert_eq!(event.reasoning, Some(5));
        assert_eq!(event.requests, Some(1));
        assert_eq!(event.estimated_usd_micros, Some(1_234));
        assert_eq!(event.cost_source.as_deref(), Some("estimate"));
        assert_eq!(event.at_ms, 1_700_000_000_999);
        assert_eq!(event.status, "succeeded");
    }

    #[test]
    fn handles_top_level_pi_id_missing_metrics_and_zero_cost() {
        let pi_row = json!({
            "timestamp": 5,
            "id": "top_2",
            "message": {"role": "assistant"}
        });
        let event = parse(&pi_row, "pi", "conv_pi", "machine").unwrap();
        assert_eq!(event.id, "conv_pi:top_2");
        assert_eq!(event.task_id.as_deref(), Some("conv_pi:top_2"));
        assert_eq!(event.model, None);
        assert_eq!(event.provider, None);
        assert_eq!(event.input, None);
        assert_eq!(event.cached, None);
        assert_eq!(event.output, None);
        assert_eq!(event.reasoning, None);
        assert_eq!(event.requests, Some(1));
        assert_eq!(event.at_ms, 5);
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.cost_source, None);

        let opencode_row = json!({
            "role": "assistant",
            "id": "msg_OC-2",
            "time": {"created": 6},
            "tokens": {},
            "cost": 0
        });
        let event = parse(&opencode_row, "opencode", "conv_oc", "machine").unwrap();
        assert_eq!(event.input, None);
        assert_eq!(event.cached, None);
        assert_eq!(event.output, None);
        assert_eq!(event.reasoning, None);
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.cost_source, None);
        assert_eq!(event.at_ms, 6);
    }

    #[test]
    fn respects_explicit_error_status_for_all_adapters() {
        let claude_row = json!({
            "type": "assistant",
            "isApiErrorMessage": true,
            "timestamp": "1970-01-01T00:00:02Z",
            "message": {
                "id": "msg_err",
                "role": "assistant",
                "model": "model-a"
            }
        });
        let event = parse(&claude_row, "claude-code", "conv", "machine").unwrap();
        assert_eq!(event.status, "failed");

        let pi_row = json!({
            "timestamp": 7,
            "message": {
                "role": "assistant",
                "id": "msg_pi_err",
                "stopReason": "error",
                "usage": {
                    "input": 1,
                    "output": 2,
                    "cost": {"total": 0.000002}
                }
            }
        });
        let event = parse(&pi_row, "pi", "conv", "machine").unwrap();
        assert_eq!(event.status, "failed");
        assert_eq!(event.estimated_usd_micros, Some(2));
        assert_eq!(event.cost_source.as_deref(), Some("estimate"));

        let opencode_row = json!({
            "role": "assistant",
            "id": "msg_oc_err",
            "error": {"name": "APIError"},
            "time": {"created": 8},
            "cost": 0.000003
        });
        let event = parse(&opencode_row, "opencode", "conv", "machine").unwrap();
        assert_eq!(event.status, "failed");
        assert_eq!(event.estimated_usd_micros, Some(3));
    }

    #[test]
    fn rejects_unsafe_or_invalid_inputs() {
        let good = json!({
            "type": "assistant",
            "timestamp": "1970-01-01T00:00:02Z",
            "message": {
                "id": "Msg_1",
                "role": "assistant",
                "model": "Model-X",
                "usage": {"input_tokens": 1}
            }
        });

        assert!(parse(&good, "unknown", "conv", "machine").is_none());
        assert!(parse(&good, "claude-code", "bad conv", "machine").is_none());
        assert!(parse(&good, "claude-code", "conv", "bad machine").is_none());
        assert!(parse(&good, "claude-code", "conv", "Machine").is_some());

        let mut row = good.clone();
        row["message"]["id"] = json!("bad id");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good.clone();
        row["message"]["model"] = json!("bad model");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good.clone();
        row["message"]["model"] = json!("a".repeat(129));
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good.clone();
        row["timestamp"] = json!("not-a-timestamp");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good.clone();
        row["type"] = json!("user");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good.clone();
        row["parentID"] = json!("bad parent");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());

        let mut row = good;
        row["message"].as_object_mut().unwrap().remove("id");
        assert!(parse(&row, "claude-code", "conv", "machine").is_none());
    }
}
