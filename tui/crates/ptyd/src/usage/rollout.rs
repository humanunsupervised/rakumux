use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use session_core::usage::UsageEvent;

use super::codex::{Counters, Meter};

const CATALOG_PROVIDERS: [&str; 7] = [
    "openai",
    "azure",
    "anthropic",
    "google",
    "openrouter",
    "ollama",
    "lmstudio",
];

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    turn: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    turn_provider: Option<String>,
    #[serde(default)]
    provider_override: bool,
    #[serde(default)]
    started_ms: Option<i64>,
    #[serde(default)]
    meter: Meter,
    #[serde(default)]
    reset: bool,
}

impl State {
    pub fn consume(&mut self, row: &Value, thread: &str, machine: &str) -> Option<UsageEvent> {
        if !valid(thread) {
            return None;
        }
        let kind = row.get("type")?.as_str()?;
        if kind == "session_meta" {
            self.consume_session_meta(row.get("payload"));
            return None;
        }
        let at_ms = DateTime::parse_from_rfc3339(row.get("timestamp")?.as_str()?)
            .ok()?
            .timestamp_millis();

        match kind {
            "turn_context" => {
                match row.get("payload").and_then(Value::as_object) {
                    Some(payload) => self.consume_context(payload, at_ms),
                    None => self.clear(),
                }
                None
            }
            "event_msg" => {
                let payload = row.get("payload")?.as_object()?;
                match payload.get("type")?.as_str()? {
                    "task_started" => {
                        self.clear();
                        self.started_ms = Some(at_ms);
                        None
                    }
                    "token_count" => self.consume_tokens(payload, at_ms, thread, machine),
                    "task_complete" => {
                        self.consume_end(payload, at_ms, thread, machine, "succeeded")
                    }
                    "turn_aborted" => {
                        self.consume_end(payload, at_ms, thread, machine, "cancelled")
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn consume_session_meta(&mut self, payload: Option<&Value>) {
        let Some(payload) = payload.and_then(Value::as_object) else {
            return;
        };
        let Some(value) = payload.get("model_provider") else {
            return;
        };
        self.provider = value
            .as_str()
            .and_then(catalog_provider)
            .map(str::to_string);
    }

    fn consume_context(&mut self, payload: &Map<String, Value>, at_ms: i64) {
        let Some(turn) = payload
            .get("turn_id")
            .and_then(Value::as_str)
            .filter(|value| valid(value))
        else {
            self.clear();
            return;
        };
        let Some(model) = optional_identifier(payload.get("model")) else {
            self.clear();
            return;
        };
        let Some(effort) = optional_identifier(payload.get("effort")) else {
            self.clear();
            return;
        };
        let provider = payload.get("model_provider");

        if self.turn.as_deref() != Some(turn) {
            self.reset = true;
            if self.turn.is_some() || self.started_ms.is_none() {
                self.started_ms = Some(at_ms);
            }
        }
        self.turn = Some(turn.to_string());
        self.model = model;
        self.effort = effort;
        if let Some(value) = provider {
            self.turn_provider = value
                .as_str()
                .and_then(catalog_provider)
                .map(str::to_string);
            self.provider_override = true;
        } else {
            self.turn_provider = None;
            self.provider_override = false;
        }
    }

    fn consume_tokens(
        &mut self,
        payload: &Map<String, Value>,
        at_ms: i64,
        thread: &str,
        machine: &str,
    ) -> Option<UsageEvent> {
        let info = payload.get("info")?;
        let totals = counters(info)?;
        let id = format!(
            "{}:{}:{}:{}:{}:{}",
            thread,
            self.turn.as_deref().unwrap_or_default(),
            totals.input,
            totals.cached,
            totals.output,
            totals.reasoning
        );
        let has_turn = self.turn.is_some();
        let reset = has_turn && self.reset;
        let delta = self.meter.observe(at_ms, totals, reset)?;
        if !has_turn {
            return None;
        }
        if reset {
            self.reset = false;
        }
        let costs = RequestCosts::from_token_count(payload, info).normalize();
        let turn = self.turn.as_deref()?;
        Some(UsageEvent {
            id,
            source: "codex".into(),
            machine: machine.to_string(),
            harness: "codex".into(),
            run_id: format!("{thread}:{turn}"),
            status: "running".into(),
            at_ms,
            provider: self.current_provider().map(str::to_string),
            model: self.model.clone(),
            effort: self.effort.clone(),
            input: Some(delta.input),
            cached: Some(delta.cached),
            output: Some(delta.output),
            reasoning: Some(delta.reasoning),
            requests: Some(1),
            reported_usd_micros: costs.reported_usd_micros,
            estimated_usd_micros: costs.estimated_usd_micros,
            estimated_credit_micros: costs.estimated_credit_micros,
            subscription: costs.subscription,
            cost_source: costs.cost_source.map(str::to_string),
            ..Default::default()
        })
    }

    fn consume_end(
        &mut self,
        payload: &Map<String, Value>,
        at_ms: i64,
        thread: &str,
        machine: &str,
        status: &str,
    ) -> Option<UsageEvent> {
        if let Some(turn_id) = payload.get("turn_id").and_then(Value::as_str) {
            if self.turn.as_deref() != Some(turn_id) {
                return None;
            }
        }
        let turn = self.turn.as_deref()?;
        let duration = payload
            .get("duration_ms")
            .and_then(Value::as_u64)
            .or_else(|| {
                self.started_ms
                    .and_then(|start| at_ms.checked_sub(start))
                    .and_then(|ms| u64::try_from(ms).ok())
            });
        Some(UsageEvent {
            id: format!("{thread}:{turn}:{status}"),
            source: "codex".into(),
            machine: machine.to_string(),
            harness: "codex".into(),
            run_id: format!("{thread}:{turn}"),
            status: status.to_string(),
            at_ms,
            provider: self.current_provider().map(str::to_string),
            model: self.model.clone(),
            effort: self.effort.clone(),
            duration_ms: duration,
            requests: Some(0),
            ..Default::default()
        })
    }

    fn current_provider(&self) -> Option<&str> {
        if self.provider_override {
            self.turn_provider.as_deref()
        } else {
            self.provider.as_deref()
        }
    }

    fn clear(&mut self) {
        self.turn = None;
        self.model = None;
        self.effort = None;
        self.turn_provider = None;
        self.provider_override = false;
        self.started_ms = None;
        self.reset = false;
    }
}

fn catalog_provider(value: &str) -> Option<&str> {
    if CATALOG_PROVIDERS.contains(&value) {
        Some(value)
    } else {
        None
    }
}

struct RequestCosts {
    subscription: Option<bool>,
    reported_usd_micros: Option<u64>,
    estimated_usd_micros: Option<u64>,
    estimated_credit_micros: Option<u64>,
}

impl RequestCosts {
    fn from_token_count(payload: &Map<String, Value>, info: &Value) -> Self {
        Self {
            subscription: token_field(payload, info, "subscription").and_then(Value::as_bool),
            reported_usd_micros: token_field(payload, info, "reported_usd_micros")
                .and_then(Value::as_u64),
            estimated_usd_micros: token_field(payload, info, "estimated_usd_micros")
                .and_then(Value::as_u64),
            estimated_credit_micros: token_field(payload, info, "estimated_credit_micros")
                .and_then(Value::as_u64),
        }
    }

    fn normalize(self) -> EventCosts {
        let RequestCosts {
            subscription,
            reported_usd_micros,
            estimated_usd_micros,
            estimated_credit_micros,
        } = self;

        if subscription == Some(true) {
            return EventCosts {
                subscription,
                reported_usd_micros: None,
                estimated_usd_micros: None,
                estimated_credit_micros,
                cost_source: Some("subscription"),
            };
        }
        if let Some(reported) = reported_usd_micros {
            return EventCosts {
                subscription,
                reported_usd_micros: Some(reported),
                estimated_usd_micros: None,
                estimated_credit_micros: None,
                cost_source: Some("provider"),
            };
        }
        if let Some(estimated) = estimated_usd_micros {
            return EventCosts {
                subscription,
                reported_usd_micros: None,
                estimated_usd_micros: Some(estimated),
                estimated_credit_micros: None,
                cost_source: Some("estimate"),
            };
        }
        if let Some(credit) = estimated_credit_micros {
            return EventCosts {
                subscription,
                reported_usd_micros: None,
                estimated_usd_micros: None,
                estimated_credit_micros: Some(credit),
                cost_source: Some("estimate"),
            };
        }
        EventCosts {
            subscription,
            reported_usd_micros: None,
            estimated_usd_micros: None,
            estimated_credit_micros: None,
            cost_source: None,
        }
    }
}

struct EventCosts {
    subscription: Option<bool>,
    reported_usd_micros: Option<u64>,
    estimated_usd_micros: Option<u64>,
    estimated_credit_micros: Option<u64>,
    cost_source: Option<&'static str>,
}

fn token_field<'a>(
    payload: &'a Map<String, Value>,
    info: &'a Value,
    key: &str,
) -> Option<&'a Value> {
    payload.get(key).or_else(|| info.get(key))
}

fn counters(info: &Value) -> Option<Counters> {
    let usage = info.get("total_token_usage")?.as_object()?;
    Some(Counters {
        input: usage.get("input_tokens")?.as_u64()?,
        cached: usage.get("cached_input_tokens")?.as_u64()?,
        output: usage.get("output_tokens")?.as_u64()?,
        reasoning: usage.get("reasoning_output_tokens")?.as_u64()?,
    })
}

fn optional_identifier(value: Option<&Value>) -> Option<Option<String>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) if valid(text) => Some(Some(text.clone())),
        _ => None,
    }
}

fn valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(second: u64) -> String {
        format!("2026-01-01T00:00:{second:02}Z")
    }

    fn session_row(provider: &str) -> Value {
        json!({
            "type": "session_meta",
            "payload": { "model_provider": provider }
        })
    }

    fn started_row(second: u64) -> Value {
        json!({
            "timestamp": at(second),
            "type": "event_msg",
            "payload": { "type": "task_started" }
        })
    }

    fn context_row(second: u64, turn: &str, model: &str, provider: Option<&str>) -> Value {
        let mut payload = json!({
            "turn_id": turn,
            "model": model,
            "effort": "high"
        });
        if let Some(provider) = provider {
            payload["model_provider"] = json!(provider);
        }
        json!({
            "timestamp": at(second),
            "type": "turn_context",
            "payload": payload
        })
    }

    fn token_row_with(
        second: u64,
        input: u64,
        cached: u64,
        output: u64,
        reasoning: u64,
        extra: Value,
    ) -> Value {
        let mut payload = json!({
            "type": "token_count",
            "info": {
                "total_token_usage": {
                    "input_tokens": input,
                    "cached_input_tokens": cached,
                    "output_tokens": output,
                    "reasoning_output_tokens": reasoning
                }
            }
        });
        if let (Some(target), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        json!({
            "timestamp": at(second),
            "type": "event_msg",
            "payload": payload
        })
    }

    fn token_row(second: u64, input: u64, cached: u64, output: u64, reasoning: u64) -> Value {
        token_row_with(second, input, cached, output, reasoning, json!({}))
    }

    fn event_with_cost(extra: Value) -> UsageEvent {
        let mut state = State::default();
        assert!(state
            .consume(
                &context_row(0, "turn-a", "gpt-5", None),
                "thread-a",
                "machine-a",
            )
            .is_none());
        state
            .consume(
                &token_row_with(1, 10, 0, 4, 1, extra),
                "thread-a",
                "machine-a",
            )
            .unwrap()
    }

    #[test]
    fn subscription_never_emits_usd() {
        let event = event_with_cost(json!({
            "subscription": true,
            "reported_usd_micros": 100,
            "estimated_usd_micros": 80,
            "estimated_credit_micros": 25
        }));
        assert_eq!(event.subscription, Some(true));
        assert_eq!(event.reported_usd_micros, None);
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.estimated_credit_micros, Some(25));
        assert_eq!(event.cost_source.as_deref(), Some("subscription"));

        let event = event_with_cost(json!({
            "subscription": true,
            "reported_usd_micros": 100
        }));
        assert_eq!(event.estimated_credit_micros, None);
        assert_eq!(event.cost_source.as_deref(), Some("subscription"));
    }

    #[test]
    fn missing_or_invalid_cost_stays_unknown() {
        let event = event_with_cost(json!({}));
        assert_eq!(event.subscription, None);
        assert_eq!(event.reported_usd_micros, None);
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.estimated_credit_micros, None);
        assert_eq!(event.cost_source, None);

        let event = event_with_cost(json!({
            "subscription": "true",
            "reported_usd_micros": -1,
            "estimated_usd_micros": "100",
            "estimated_credit_micros": 1.5
        }));
        assert_eq!(event.subscription, None);
        assert_eq!(event.reported_usd_micros, None);
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.estimated_credit_micros, None);
        assert_eq!(event.cost_source, None);
    }

    #[test]
    fn reported_cost_precedes_estimates() {
        let event = event_with_cost(json!({
            "reported_usd_micros": 120,
            "estimated_usd_micros": 100,
            "estimated_credit_micros": 50
        }));
        assert_eq!(event.reported_usd_micros, Some(120));
        assert_eq!(event.estimated_usd_micros, None);
        assert_eq!(event.estimated_credit_micros, None);
        assert_eq!(event.cost_source.as_deref(), Some("provider"));

        let event = event_with_cost(json!({
            "subscription": false,
            "estimated_usd_micros": 100,
            "estimated_credit_micros": 50
        }));
        assert_eq!(event.subscription, Some(false));
        assert_eq!(event.estimated_usd_micros, Some(100));
        assert_eq!(event.estimated_credit_micros, None);
        assert_eq!(event.cost_source.as_deref(), Some("estimate"));

        let event = event_with_cost(json!({ "estimated_credit_micros": 50 }));
        assert_eq!(event.estimated_credit_micros, Some(50));
        assert_eq!(event.cost_source.as_deref(), Some("estimate"));
    }

    #[test]
    fn provider_is_captured_persisted_and_overridden() {
        let mut state = State::default();
        assert!(state
            .consume(&session_row("openai"), "thread-a", "machine-a")
            .is_none());
        assert!(state
            .consume(
                &context_row(0, "turn-1", "gpt-5", None),
                "thread-a",
                "machine-a",
            )
            .is_none());

        let first = state
            .consume(&token_row(1, 10, 2, 4, 1), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(first.provider.as_deref(), Some("openai"));
        assert_eq!(first.model.as_deref(), Some("gpt-5"));
        assert_eq!(first.run_id, "thread-a:turn-1");

        assert!(state
            .consume(
                &context_row(2, "turn-2", "claude", Some("anthropic")),
                "thread-a",
                "machine-a",
            )
            .is_none());
        let second = state
            .consume(&token_row(3, 3, 1, 2, 1), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(second.provider.as_deref(), Some("anthropic"));
        assert_eq!(second.model.as_deref(), Some("claude"));
        assert_eq!(second.run_id, "thread-a:turn-2");

        assert!(state
            .consume(&started_row(4), "thread-a", "machine-a")
            .is_none());
        assert!(state
            .consume(
                &context_row(4, "turn-3", "gpt-5", None),
                "thread-a",
                "machine-a",
            )
            .is_none());
        let third = state
            .consume(&token_row(5, 20, 2, 4, 1), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(third.provider.as_deref(), Some("openai"));
        assert_eq!(third.model.as_deref(), Some("gpt-5"));
        assert_eq!(third.run_id, "thread-a:turn-3");
    }

    #[test]
    fn unknown_custom_provider_is_redacted() {
        let mut state = State::default();
        assert!(state
            .consume(
                &json!({
                    "type": "session_meta",
                    "payload": { "model_provider": "deployment-secret-42" }
                }),
                "thread-a",
                "machine-a",
            )
            .is_none());
        assert!(state
            .consume(
                &context_row(0, "turn-1", "gpt-5", None),
                "thread-a",
                "machine-a",
            )
            .is_none());
        let event = state
            .consume(&token_row(1, 10, 0, 4, 1), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(event.provider, None);
        let serialized = serde_json::to_string(&state).unwrap();
        assert!(!serialized.contains("deployment-secret-42"));

        let mut state = State::default();
        assert!(state
            .consume(&session_row("openai"), "thread-a", "machine-a")
            .is_none());
        assert!(state
            .consume(
                &context_row(0, "turn-1", "gpt-5", Some("https://deployment.example")),
                "thread-a",
                "machine-a",
            )
            .is_none());
        let event = state
            .consume(&token_row(1, 10, 0, 4, 1), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(event.provider, None);
        let serialized = serde_json::to_string(&state).unwrap();
        assert!(!serialized.contains("deployment.example"));
    }

    #[test]
    fn raw_content_is_not_emitted_or_stored() {
        let mut state = State::default();
        assert!(state
            .consume(
                &json!({
                    "type": "session_meta",
                    "payload": {
                        "model_provider": "openai",
                        "instructions": "SECRET_INSTRUCTIONS",
                        "cwd": "/secret/workspace"
                    }
                }),
                "thread-a",
                "machine-a",
            )
            .is_none());
        assert!(state
            .consume(
                &json!({
                    "timestamp": at(1),
                    "type": "turn_context",
                    "payload": {
                        "turn_id": "turn-a",
                        "model": "gpt-5",
                        "effort": "high",
                        "prompt": "SECRET_PROMPT"
                    }
                }),
                "thread-a",
                "machine-a",
            )
            .is_none());
        let event = state
            .consume(
                &token_row_with(2, 10, 0, 4, 1, json!({ "content": "SECRET_OUTPUT" })),
                "thread-a",
                "machine-a",
            )
            .unwrap();
        let event_json = serde_json::to_string(&event).unwrap();
        let state_json = serde_json::to_string(&state).unwrap();
        for secret in [
            "SECRET_INSTRUCTIONS",
            "SECRET_PROMPT",
            "SECRET_OUTPUT",
            "/secret/workspace",
        ] {
            assert!(!event_json.contains(secret));
            assert!(!state_json.contains(secret));
        }
        assert_eq!(event.model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn existing_cursors_deserialize_with_default_provider_fields() {
        let old = json!({
            "turn": "turn-old",
            "model": "gpt-5",
            "effort": "high",
            "started_ms": 1000,
            "meter": {
                "last": {
                    "input": 10,
                    "cached": 2,
                    "output": 4,
                    "reasoning": 1
                },
                "at_ms": 2000
            },
            "reset": false
        });
        let mut state: State = serde_json::from_value(old).unwrap();
        assert_eq!(state.current_provider(), None);
        assert!(!state.provider_override);
        let event = state
            .consume(&token_row(1, 14, 3, 6, 2), "thread-a", "machine-a")
            .unwrap();
        assert_eq!(event.input, Some(4));
        assert_eq!(event.cached, Some(1));
        assert_eq!(event.output, Some(2));
        assert_eq!(event.reasoning, Some(1));
        assert_eq!(event.provider, None);
    }
}
