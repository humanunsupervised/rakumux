//! `rakumux heartbeat`: tasks the daemon runs on a clock (`ls`, `show`,
//! `runs`, `add`, `update`, `enable`, `pause`, `run`, `rm`). From inside a session
//! (an agent) `add`, `update` and `run` work too, without the user's
//! approval: a complete one it adds is on at once, and one it adds without
//! its prompt or schedule turns on once its `update` saves them; `enable`,
//! `pause` and `rm` are the user's.

use super::args::{HeartbeatAddArgs, HeartbeatCommand, HeartbeatUpdateArgs, ScheduleArgs};
use super::table::{self, ago, Column};
use super::{output_error, CliError, Invocation};
use crate::printable::{printable, printable_lines};
use serde_json::json;
use session_core::api::{ApiError, ErrorCode};
use session_core::client::SessionApi;
use session_core::heartbeat::{
    Heartbeat, HeartbeatEdit, HeartbeatFields, HeartbeatRunRecord, HeartbeatSpec, RunOutcome,
    RunPlace, Schedule, Weekday, MAX_RUN_RECORD_LIMIT,
};
use session_core::ids::{HeartbeatId, SessionId};
use session_core::model::ScopeRoot;
use session_core::model::{SessionStatus, SessionView};
use std::collections::HashMap;
use std::io::{Read, Write};

pub(crate) fn run(
    api: &dyn SessionApi,
    invocation: &Invocation,
    command: HeartbeatCommand,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    match command {
        HeartbeatCommand::Ls { json, folder, all } => {
            let scope = match (folder, all) {
                (_, true) => None,
                (Some(dir), false) => Some(invocation.folder_root(&dir)?),
                (None, false) => Some(here(api, invocation)?),
            };
            ls(api, scope.as_ref(), json, out)
        }
        HeartbeatCommand::Show { target, json } => {
            let heartbeat = find(api, invocation, &target)?;
            show(&heartbeat, json, out)
        }
        HeartbeatCommand::Add(args) => add(api, invocation, args, out),
        HeartbeatCommand::Update(args) => update(api, invocation, args, out),
        HeartbeatCommand::Enable { target } => {
            let heartbeat = find(api, invocation, &target)?;
            let heartbeat = api.heartbeat_enable(&heartbeat.id, true)?;
            done(out, &heartbeat, "runs on its schedule")
        }
        HeartbeatCommand::Pause { target } => {
            let heartbeat = find(api, invocation, &target)?;
            let heartbeat = api.heartbeat_enable(&heartbeat.id, false)?;
            done(out, &heartbeat, "is paused")
        }
        HeartbeatCommand::Run { target } => {
            let heartbeat = find(api, invocation, &target)?;
            let session = api.heartbeat_run(&heartbeat.id)?;
            writeln!(out, "Started {} ({})", printable(&session.name), session.id)
                .map_err(output_error)?;
            Ok(0)
        }
        HeartbeatCommand::Runs {
            target,
            limit,
            json,
        } => {
            let heartbeat = find(api, invocation, &target)?;
            runs(api, &heartbeat, limit, json, out)
        }
        HeartbeatCommand::Rm { target } => {
            let heartbeat = find(api, invocation, &target)?;
            api.heartbeat_delete(&heartbeat.id)?;
            writeln!(
                out,
                "Deleted heartbeat {} (its runs and their sessions stay as sessions)",
                printable(&heartbeat.name)
            )
            .map_err(output_error)?;
            Ok(0)
        }
    }
}

/// The folder this command runs in: the current directory's for the user,
/// the session's own for an agent.
fn here(api: &dyn SessionApi, invocation: &Invocation) -> Result<ScopeRoot, CliError> {
    invocation.display_scope(api)
}

fn ls(
    api: &dyn SessionApi,
    scope: Option<&ScopeRoot>,
    json: bool,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let heartbeats = api.heartbeats(scope)?;
    if json {
        writeln!(out, "{}", json!({ "heartbeats": heartbeats })).map_err(output_error)?;
        return Ok(0);
    }
    let now = table::now();
    let cells = |cell: &dyn Fn(&Heartbeat) -> String| heartbeats.iter().map(cell).collect();
    let mut columns = vec![Column::new("NAME", cells(&|h| h.name.clone()))];
    if scope.is_none() {
        columns.push(Column::new(
            "FOLDER",
            cells(&|h| h.scope.path().display().to_string()),
        ));
    }
    columns.extend([
        Column::new(
            "SCHEDULE",
            cells(&|h| h.schedule.as_ref().map_or("-".into(), Schedule::to_string)),
        ),
        Column::new("STATE", cells(&|h| state(h).into())),
        Column::new(
            "NEXT",
            cells(&|h| h.next_run_at.map_or("-".into(), |at| until(now, at))),
        ),
        Column::new("LAST", cells(&|h| last(now, h))),
        Column::new("ID", cells(&|h| h.handle())),
    ]);
    out.write_all(table::render(columns).as_bytes())
        .map_err(output_error)?;
    Ok(0)
}

fn show(heartbeat: &Heartbeat, json: bool, out: &mut dyn Write) -> Result<i32, CliError> {
    if json {
        writeln!(out, "{}", json!({ "heartbeat": heartbeat })).map_err(output_error)?;
        return Ok(0);
    }
    let now = table::now();
    let schedule = heartbeat
        .schedule
        .as_ref()
        .map_or("-".into(), Schedule::to_string);
    let mut text = format!(
        "{}  {}\nfolder:   {}\nstate:    {}\nschedule: {schedule}\nnext:     {}\nlast:     {}\nruns:     {}\ncommand:  {}\nprompt:\n",
        heartbeat.name,
        heartbeat.handle(),
        heartbeat.scope.path().display(),
        state(heartbeat),
        heartbeat.next_run_at.map_or("-".into(), |at| until(now, at)),
        last(now, heartbeat),
        heartbeat.runs,
        if heartbeat.command.is_empty() { "-" } else { &heartbeat.command },
    );
    let prompt = match heartbeat.prompt.trim() {
        "" => "  -".to_string(),
        prompt => prompt
            .lines()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    text.push_str(&prompt);
    text.push('\n');
    out.write_all(printable_lines(&text).as_bytes())
        .map_err(output_error)?;
    Ok(0)
}

/// `runs`: the heartbeat's run record, newest first, `limit` of it.
fn runs(
    api: &dyn SessionApi,
    heartbeat: &Heartbeat,
    limit: u32,
    json: bool,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let mut runs: Vec<HeartbeatRunRecord> = Vec::new();
    let mut more = true;
    while more && runs.len() < limit as usize {
        let page = api.heartbeat_runs(
            &heartbeat.id,
            Some((limit - runs.len() as u32).min(MAX_RUN_RECORD_LIMIT)),
            runs.last().map(|run| run.seq),
        )?;
        more = page.more && !page.runs.is_empty();
        runs.extend(page.runs);
    }
    let started = run_sessions(api)?;
    let sessions_of = |run: &HeartbeatRunRecord| -> &[SessionView] {
        run.run
            .session_id
            .as_ref()
            .and_then(|id| started.get(id))
            .map_or(&[], Vec::as_slice)
    };
    if json {
        let mut listed = Vec::with_capacity(runs.len());
        for run in &runs {
            let mut value =
                serde_json::to_value(run).map_err(|e| CliError::internal(e.to_string()))?;
            let sessions = sessions_of(run)
                .iter()
                .map(super::commands::session_json)
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(map) = value.as_object_mut() {
                map.insert("sessions".into(), json!(sessions));
            }
            listed.push(value);
        }
        writeln!(out, "{}", json!({ "runs": listed, "more": more })).map_err(output_error)?;
        return Ok(0);
    }
    if runs.is_empty() {
        writeln!(out, "No runs yet").map_err(output_error)?;
        return Ok(0);
    }
    let now = table::now();
    // Each run, then the sessions it started under it.
    let rows: Vec<RunRow> = runs
        .iter()
        .flat_map(|run| {
            std::iter::once(RunRow::Run(run)).chain(sessions_of(run).iter().map(RunRow::Session))
        })
        .collect();
    let cells = |cell: &dyn Fn(&RunRow) -> String| rows.iter().map(cell).collect();
    let columns = vec![
        Column::new(
            "RUN",
            cells(&|row| match row {
                RunRow::Run(r) => match r.run.run {
                    0 => "-".into(),
                    n => format!("#{n}"),
                },
                RunRow::Session(s) => format!("  └ {}", s.name),
            }),
        ),
        Column::new(
            "STARTED",
            cells(&|row| match row {
                RunRow::Run(r) => ago(now, r.run.at),
                RunRow::Session(s) => ago(now, s.created_at),
            }),
        ),
        Column::new(
            "OUTCOME",
            cells(&|row| match row {
                RunRow::Run(r) => run_outcome(r),
                RunRow::Session(_) => String::new(),
            }),
        ),
        Column::new(
            "SESSION",
            cells(&|row| match row {
                RunRow::Run(r) => run_session(r),
                RunRow::Session(s) => session_status(s),
            }),
        ),
        Column::optional(
            "FOLDER",
            cells(&|row| match row {
                RunRow::Run(_) => String::new(),
                RunRow::Session(s) => s.scope.path().display().to_string(),
            }),
        ),
        Column::new(
            "ID",
            cells(&|row| match row {
                RunRow::Run(r) => r
                    .run
                    .session_id
                    .as_ref()
                    .map_or("-".into(), ToString::to_string),
                RunRow::Session(s) => s.id.to_string(),
            }),
        ),
    ];
    out.write_all(table::render(columns).as_bytes())
        .map_err(output_error)?;
    if more {
        writeln!(out, "(older runs: --limit {})", limit.saturating_mul(2)).map_err(output_error)?;
    }
    Ok(0)
}

/// A row of `heartbeat runs`: a run, or a session it started.
enum RunRow<'a> {
    Run(&'a HeartbeatRunRecord),
    Session(&'a SessionView),
}

/// The sessions each run started (and those they did), by the run's
/// session, oldest first: none from a daemon that can't list every folder.
fn run_sessions(api: &dyn SessionApi) -> Result<HashMap<SessionId, Vec<SessionView>>, CliError> {
    let sessions = match api.list_all(true) {
        Ok(sessions) => sessions,
        Err(error) if error.code == ErrorCode::Unsupported => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let mut started: HashMap<SessionId, Vec<SessionView>> = HashMap::new();
    for session in sessions {
        if let Some(parent) = &session.heartbeat_run {
            started
                .entry(parent.session.clone())
                .or_default()
                .push(session);
        }
    }
    for sessions in started.values_mut() {
        sessions.sort_by(|a, b| (a.created_at, a.id.as_str()).cmp(&(b.created_at, b.id.as_str())));
    }
    Ok(started)
}

/// A session's status as `runs` says a run's: live and what its agent
/// does, exited or dead.
fn session_status(session: &SessionView) -> String {
    match session.status {
        SessionStatus::Live => format!("live, {:?}", session.lifecycle).to_lowercase(),
        SessionStatus::Exited => "exited".into(),
        SessionStatus::Dead => "dead".into(),
        SessionStatus::Unknown => "-".into(),
    }
}

/// What became of a run's task, and why when it didn't start.
fn run_outcome(run: &HeartbeatRunRecord) -> String {
    let label = match run.run.outcome {
        RunOutcome::Unknown => "-",
        outcome => outcome.label(),
    };
    match (&run.run.detail, run.run.outcome) {
        (Some(detail), RunOutcome::Skipped | RunOutcome::Failed | RunOutcome::NoAgent) => {
            format!("{label}: {detail}")
        }
        _ => label.into(),
    }
}

/// Where a run's session is: its status, in the session history, or gone.
fn run_session(run: &HeartbeatRunRecord) -> String {
    match (run.place, run.status) {
        (Some(RunPlace::Listed), Some(SessionStatus::Live)) => {
            run.lifecycle.map_or("live".into(), |lifecycle| {
                format!("live, {lifecycle:?}").to_lowercase()
            })
        }
        (Some(RunPlace::Listed), Some(SessionStatus::Exited)) => "exited".into(),
        (Some(RunPlace::Listed), _) => "dead".into(),
        (Some(RunPlace::History), _) => "deleted (rakumux restore)".into(),
        (Some(RunPlace::Gone), _) => "gone".into(),
        (Some(RunPlace::Unknown), _) => "-".into(),
        (None, _) => "none".into(),
    }
}

fn add(
    api: &dyn SessionApi,
    invocation: &Invocation,
    args: HeartbeatAddArgs,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let scope = match &args.folder {
        Some(dir) => Some(invocation.folder_root(dir)?),
        None => invocation.request_scope(api)?,
    };
    let fields = HeartbeatFields {
        agent: args.agent,
        command: args.command,
        prompt: prompt(args.prompt, &args.words)?,
        schedule: schedule(&args.schedule)?,
        by_agent: false,
    };
    let complete = fields.prompt.is_some() && fields.schedule.is_some();
    let heartbeat = api.heartbeat_create(HeartbeatSpec {
        scope,
        name: args.name,
        fields,
        enabled: complete && !args.paused,
    })?;
    if args.json {
        return show(&heartbeat, true, out);
    }
    done(out, &heartbeat, "made")
}

fn update(
    api: &dyn SessionApi,
    invocation: &Invocation,
    args: HeartbeatUpdateArgs,
    out: &mut dyn Write,
) -> Result<i32, CliError> {
    let found = find(api, invocation, &args.target)?;
    let edit = HeartbeatEdit {
        id: found.id,
        name: args.name,
        fields: HeartbeatFields {
            agent: args.agent,
            command: args.command,
            prompt: prompt(args.prompt, &args.words)?,
            schedule: schedule(&args.schedule)?,
            by_agent: false,
        },
    };
    let heartbeat = api.heartbeat_update(edit)?;
    if args.json {
        return show(&heartbeat, true, out);
    }
    done(out, &heartbeat, "changed")
}

/// One line: what happened, and what the heartbeat does now.
fn done(out: &mut dyn Write, heartbeat: &Heartbeat, what: &str) -> Result<i32, CliError> {
    let then = match (
        heartbeat.enabled,
        heartbeat.awaiting_approval,
        heartbeat.is_complete(),
    ) {
        (true, _, _) => format!(
            "; next run {}",
            heartbeat
                .next_run_at
                .map_or("-".into(), |at| until(table::now(), at))
        ),
        (false, true, false) => {
            "; it turns on once its prompt and schedule are saved (`rakumux heartbeat update`)"
                .into()
        }
        (false, true, true) => "; it turns on with its agent's next update".into(),
        (false, false, false) => "; it runs once it has a prompt and a schedule".into(),
        (false, false, true) => "; paused".into(),
    };
    writeln!(
        out,
        "Heartbeat {} ({}) {what}{then}",
        printable(&heartbeat.name),
        heartbeat.handle()
    )
    .map_err(output_error)?;
    Ok(0)
}

/// `on`, `paused`, `setting up` (its agent is) or `incomplete`.
fn state(heartbeat: &Heartbeat) -> &'static str {
    match (heartbeat.enabled, heartbeat.awaiting_approval) {
        (true, _) => "on",
        (false, true) => "setting up",
        (false, false) if !heartbeat.is_complete() => "incomplete",
        (false, false) => "paused",
    }
}

/// The last run: how long ago and what became of it.
fn last(now: i64, heartbeat: &Heartbeat) -> String {
    match &heartbeat.last_run {
        Some(run) => {
            let number = match run.run {
                0 => String::new(),
                n => format!("#{n} "),
            };
            format!("{number}{} {}", run.outcome.label(), ago(now, run.at))
        }
        None => "-".into(),
    }
}

/// `in 25m`, `in 3h`, `in 2d`, or `now`.
fn until(now: i64, at: i64) -> String {
    let seconds = at - now;
    match seconds {
        s if s <= 0 => "now".into(),
        s if s < 60 => format!("in {s}s"),
        s if s < 3_600 => format!("in {}m", s / 60),
        s if s < 86_400 => format!("in {}h", s / 3_600),
        s => format!("in {}d", s / 86_400),
    }
}

/// The task: `--prompt` (`-` reads stdin), or the words after `--`.
fn prompt(flag: Option<String>, words: &[String]) -> Result<Option<String>, CliError> {
    match (flag, words.is_empty()) {
        (Some(_), false) => Err(CliError::invalid(
            "give the task with --prompt or after --, not both",
        )),
        (Some(text), true) if text == "-" => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| CliError::invalid(format!("reading the task: {e}")))?;
            Ok(Some(text.trim_end().to_string()))
        }
        (Some(text), true) => Ok(Some(text)),
        (None, false) => Ok(Some(words.join(" "))),
        (None, true) => Ok(None),
    }
}

/// The schedule the flags name, if any.
fn schedule(args: &ScheduleArgs) -> Result<Option<Schedule>, CliError> {
    let schedule = if let Some(every) = &args.every {
        Schedule::every(every).ok_or_else(|| {
            CliError::invalid(format!("--every {every:?}: write it as 30m, 2h or 1d"))
        })?
    } else if let Some(at) = &args.daily {
        Schedule::Daily { at: at.clone() }
    } else if let (Some(days), Some(at)) = (&args.days, &args.at) {
        let days = Weekday::parse_list(days).ok_or_else(|| {
            CliError::invalid(format!(
                "--days {days:?}: name them as mon,wed,fri (or weekdays, weekends)"
            ))
        })?;
        Schedule::Weekdays {
            days,
            at: at.clone(),
        }
    } else {
        return Ok(None);
    };
    match schedule.problem() {
        Some(problem) => Err(CliError::invalid(problem)),
        None => Ok(Some(schedule)),
    }
}

/// A heartbeat by `hb_` id, else by name: this folder's, else the only one
/// of that name.
fn find(
    api: &dyn SessionApi,
    invocation: &Invocation,
    target: &str,
) -> Result<Heartbeat, CliError> {
    let heartbeats = api.heartbeats(None)?;
    let id = HeartbeatId::from_string(target);
    if let Some(found) = heartbeats.iter().find(|h| h.id == id) {
        return Ok(found.clone());
    }
    let named: Vec<&Heartbeat> = heartbeats.iter().filter(|h| h.name == target).collect();
    if let [only] = named.as_slice() {
        return Ok((*only).clone());
    }
    let here = here(api, invocation).ok();
    let mine: Vec<&&Heartbeat> = named
        .iter()
        .filter(|h| Some(&h.scope) == here.as_ref())
        .collect();
    match (named.len(), mine.as_slice()) {
        (0, _) => Err(CliError::Api(ApiError::new(
            ErrorCode::NotFound,
            format!("no heartbeat {target}"),
        ))),
        (_, [only]) => Ok((**only).clone()),
        _ => {
            let ids: Vec<String> = named.iter().map(|h| h.handle()).collect();
            Err(CliError::invalid(format!(
                "several heartbeats are named {target}: use an id ({})",
                ids.join(", ")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_people_say_them() {
        assert_eq!(until(100, 100), "now");
        assert_eq!(until(0, 1_500), "in 25m");
        assert_eq!(until(0, 7_200), "in 2h");
        assert_eq!(until(0, 200_000), "in 2d");
        let every = ScheduleArgs {
            every: Some("90m".into()),
            ..Default::default()
        };
        assert_eq!(
            schedule(&every).unwrap(),
            Some(Schedule::Every { minutes: 90 })
        );
        let fast = ScheduleArgs {
            every: Some("2m".into()),
            ..Default::default()
        };
        assert!(schedule(&fast).is_err());
        let days = ScheduleArgs {
            days: Some("weekdays".into()),
            at: Some("09:30".into()),
            ..Default::default()
        };
        assert_eq!(
            schedule(&days).unwrap().map(|s| s.to_string()).as_deref(),
            Some("mon,tue,wed,thu,fri 09:30")
        );
        assert_eq!(
            prompt(None, &["update".into(), "deps".into()])
                .unwrap()
                .as_deref(),
            Some("update deps")
        );
        assert!(prompt(Some("a".into()), &["b".into()]).is_err());
    }
}
