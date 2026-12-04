//! `rakumux usage-stats on | off | status [--json] | show`: manage opt-in
//! anonymous usage statistics locally. Never makes network calls.

use std::io::Write;

use chrono::Utc;
use serde_json::json;
use session_core::paths::Layout;

use super::args::UsageStatsCommand;
use super::{output_error, CliError};
use crate::usage::{Consent, PostHogUsageSink, UsageEnv, UsageEvent, UsageSink, UsageStore};

pub(crate) fn run(
    layout: &Layout,
    command: UsageStatsCommand,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    run_with_env(layout, command, &UsageEnv::from_env(), out)
}

pub(crate) fn run_with_env(
    layout: &Layout,
    command: UsageStatsCommand,
    env: &UsageEnv,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let store = UsageStore::for_layout(layout);
    match command {
        UsageStatsCommand::On => enable(&store, env, out),
        UsageStatsCommand::Off => disable(&store, out),
        UsageStatsCommand::Status { json } => status(&store, env, json, out),
        UsageStatsCommand::Show => show(&store, env, out),
    }
}

fn internal(error: anyhow::Error) -> CliError {
    CliError::internal(error.to_string())
}

fn enable(store: &UsageStore, env: &UsageEnv, out: &mut dyn Write) -> Result<i32, CliError> {
    let (state, _) = store
        .grant_consent(&Utc::now().to_rfc3339())
        .map_err(internal)?;
    writeln!(
        out,
        "Anonymous usage statistics are on (install_id: {}).",
        state.install_id.as_deref().unwrap_or("none")
    )
    .map_err(output_error)?;
    if let Some(reason) = env.env_suppress_reason() {
        writeln!(
            out,
            "Note: currently suppressed by {reason} in this environment."
        )
        .map_err(output_error)?;
    }
    Ok(0)
}

fn disable(store: &UsageStore, out: &mut dyn Write) -> Result<i32, CliError> {
    store.decline_consent().map_err(internal)?;
    writeln!(
        out,
        "Anonymous usage statistics are off. Install id and queued events were deleted."
    )
    .map_err(output_error)?;
    Ok(0)
}

fn status(
    store: &UsageStore,
    env: &UsageEnv,
    as_json: bool,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let state = store.load().map_err(internal)?;
    let sink = PostHogUsageSink::from_env();
    let consent_str = state.consent.map(Consent::as_str).unwrap_or("not_asked");
    let suppressed_by = env.env_suppress_reason();
    let active = state.is_granted() && suppressed_by.is_none();

    if as_json {
        let value = json!({
            "consent": consent_str,
            "active": active,
            "suppressed_by": suppressed_by,
            "install_id": state.install_id,
            "first_run_at": state.first_run_at,
            "queued_events": state.queued_events.len(),
            "pending_cli_days": state.cli_counts.len(),
            "host": sink.host(),
            "api_key_configured": sink.is_enabled(),
        });
        writeln!(out, "{value}").map_err(output_error)?;
        return Ok(0);
    }

    let summary = match (state.consent, suppressed_by) {
        (Some(Consent::Granted), Some(reason)) => {
            format!("Usage statistics: granted (suppressed by {reason})")
        }
        (Some(Consent::Granted), None) => "Usage statistics: on".to_string(),
        (Some(Consent::Declined), _) => "Usage statistics: off".to_string(),
        (None, Some(reason)) => {
            format!("Usage statistics: off (not asked; suppressed by {reason})")
        }
        (None, None) => "Usage statistics: off (not asked yet)".to_string(),
    };
    writeln!(out, "{summary}").map_err(output_error)?;
    if let Some(id) = &state.install_id {
        writeln!(out, "  install_id:    {id}").map_err(output_error)?;
    }
    if let Some(first_run) = &state.first_run_at {
        writeln!(out, "  first_run_at:  {first_run}").map_err(output_error)?;
    }
    writeln!(out, "  queued_events: {}", state.queued_events.len()).map_err(output_error)?;
    writeln!(out, "  state_file:    {}", store.path().display()).map_err(output_error)?;
    Ok(0)
}

fn show(store: &UsageStore, env: &UsageEnv, out: &mut dyn Write) -> Result<i32, CliError> {
    let state = store.load().map_err(internal)?;
    let sink = PostHogUsageSink::from_env();
    let now = Utc::now();
    let mut events = state.queued_events.clone();
    for (day, counts) in &state.cli_counts {
        if let Some(event) = UsageEvent::cli_daily(day.clone(), counts, now) {
            events.push(event);
        }
    }
    let payload = json!({
        "consent": state.consent.map(Consent::as_str).unwrap_or("not_asked"),
        "suppressed_by": env.env_suppress_reason(),
        "install_id": state.install_id,
        "first_run_at": state.first_run_at,
        "host": sink.host(),
        "api_key_configured": sink.is_enabled(),
        "queued_events": events,
    });
    let pretty =
        serde_json::to_string_pretty(&payload).map_err(|e| CliError::internal(e.to_string()))?;
    writeln!(out, "{pretty}").map_err(output_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Feature;

    #[test]
    fn cli_usage_stats_on_off_status_and_show_work_offline() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::with_home(dir.path().to_path_buf());
        let env = UsageEnv::interactive_for_tests();

        // Initially not asked.
        let mut out = Vec::new();
        assert_eq!(
            run_with_env(
                &layout,
                UsageStatsCommand::Status { json: true },
                &env,
                &mut out
            )
            .unwrap(),
            0
        );
        let status: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status["consent"], "not_asked");
        assert_eq!(status["active"], false);
        assert!(status["install_id"].is_null());

        // Turn on.
        out.clear();
        assert_eq!(
            run_with_env(&layout, UsageStatsCommand::On, &env, &mut out).unwrap(),
            0
        );
        let on_text = String::from_utf8(out.clone()).unwrap();
        assert!(
            on_text.contains("Anonymous usage statistics are on"),
            "{on_text}"
        );

        // Record a CLI command and a queued event so `show` prints them.
        let store = UsageStore::for_layout(&layout);
        store.record_cli_command("2026-12-02", "ls").unwrap();
        store
            .store_queued_events(vec![UsageEvent::feature_used(Feature::Rtop, Utc::now())])
            .unwrap();

        out.clear();
        assert_eq!(
            run_with_env(&layout, UsageStatsCommand::Show, &env, &mut out).unwrap(),
            0
        );
        let shown: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(shown["consent"], "granted");
        assert!(shown["install_id"].as_str().is_some());
        let events = shown["queued_events"].as_array().unwrap();
        assert_eq!(events.len(), 2, "{shown}");
        assert_eq!(events[0]["event"], "feature_used");
        assert_eq!(events[1]["event"], "cli_daily");
        assert_eq!(events[1]["properties"]["counts"]["ls"], 1);

        // Turn off: wipes install_id, cli_counts, and queued_events.
        out.clear();
        assert_eq!(
            run_with_env(&layout, UsageStatsCommand::Off, &env, &mut out).unwrap(),
            0
        );
        let off_text = String::from_utf8(out.clone()).unwrap();
        assert!(off_text.contains("deleted"), "{off_text}");

        out.clear();
        assert_eq!(
            run_with_env(&layout, UsageStatsCommand::Show, &env, &mut out).unwrap(),
            0
        );
        let after_off: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(after_off["consent"], "declined");
        assert!(after_off["install_id"].is_null());
        assert_eq!(after_off["queued_events"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn cli_status_reports_env_suppression() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::with_home(dir.path().to_path_buf());
        let mut env = UsageEnv::interactive_for_tests();
        env.do_not_track = true;

        let mut out = Vec::new();
        run_with_env(&layout, UsageStatsCommand::On, &env, &mut out).unwrap();
        out.clear();
        run_with_env(
            &layout,
            UsageStatsCommand::Status { json: true },
            &env,
            &mut out,
        )
        .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status["consent"], "granted");
        assert_eq!(status["active"], false);
        assert_eq!(status["suppressed_by"], "DO_NOT_TRACK");
    }

    #[test]
    fn cli_parser_recognizes_usage_stats_subcommands() {
        use crate::cli::args::{subcommand_index, CliArgs, Command, UsageStatsCommand};
        use clap::Parser;

        for (args, expected) in [
            (vec!["rakumux", "usage-stats", "on"], UsageStatsCommand::On),
            (
                vec!["rakumux", "usage-stats", "off"],
                UsageStatsCommand::Off,
            ),
            (
                vec!["rakumux", "usage-stats", "status"],
                UsageStatsCommand::Status { json: false },
            ),
            (
                vec!["rakumux", "usage-stats", "status", "--json"],
                UsageStatsCommand::Status { json: true },
            ),
            (
                vec!["rakumux", "usage-stats", "show"],
                UsageStatsCommand::Show,
            ),
        ] {
            let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            assert_eq!(subcommand_index(&owned), Some(1), "args: {args:?}");
            let parsed = CliArgs::try_parse_from(&owned).unwrap();
            assert_eq!(parsed.command, Command::UsageStats { command: expected });
        }
    }
}
