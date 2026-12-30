//! Advance a source checkpoint only in the transaction that saves its events.
use super::ledger::Ledger;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use session_core::usage::{UsageEvent, UsageSettings};

fn db(_: rusqlite::Error) -> String {
    "usage storage unavailable".into()
}

fn settings(conn: &Connection) -> Result<UsageSettings, String> {
    conn.query_row(
        "SELECT enabled, retention_days FROM settings WHERE id=1",
        [],
        |r| {
            Ok(UsageSettings {
                enabled: r.get(0)?,
                retention_days: r.get(1)?,
            })
        },
    )
    .map_err(db)
}

fn cutoff(s: &UsageSettings, now: i64) -> i64 {
    now.saturating_sub(i64::from(s.retention_days) * 86_400_000)
}

fn prune(conn: &Connection, s: &UsageSettings, now: i64) -> Result<(), String> {
    if s.enabled {
        conn.execute("DELETE FROM events WHERE at_ms < ?1", [cutoff(s, now)])
            .map_err(db)?;
    } else {
        conn.execute_batch("DELETE FROM events; DELETE FROM cursors;")
            .map_err(db)?;
    }
    Ok(())
}

impl Ledger {
    pub fn settings(&self) -> Result<UsageSettings, String> {
        settings(&self.conn)
    }

    pub fn configure(&mut self, s: &UsageSettings, now: i64) -> Result<(), String> {
        if !(1..=365).contains(&s.retention_days) {
            return Err("retention must be between 1 and 365 days".into());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute(
            "UPDATE settings SET enabled=?1,retention_days=?2 WHERE id=1",
            params![s.enabled, s.retention_days],
        )
        .map_err(db)?;
        prune(&tx, s, now)?;
        tx.commit().map_err(db)
    }

    pub fn purge(&mut self, now: i64) -> Result<(), String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        prune(&tx, &settings(&tx)?, now)?;
        tx.commit().map_err(db)
    }

    pub fn cursor(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row("SELECT value FROM cursors WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)
    }

    pub fn commit(
        &mut self,
        key: &str,
        cursor: &str,
        rows: &[UsageEvent],
        now: i64,
    ) -> Result<(), String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let s = settings(&tx)?;
        if !s.enabled {
            return Ok(());
        }
        let oldest = cutoff(&s, now);
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO events(machine,source,id,at_ms,data) VALUES(?,?,?,?,?)
                ON CONFLICT(machine,source,id) DO UPDATE SET at_ms=excluded.at_ms,data=excluded.data
                WHERE events.data <> excluded.data",
                )
                .map_err(db)?;
            for e in rows.iter().filter(|e| e.at_ms >= oldest) {
                let data = serde_json::to_string(e).map_err(|_| "invalid usage event")?;
                insert
                    .execute(params![e.machine, e.source, e.id, e.at_ms, data])
                    .map_err(db)?;
            }
        }
        tx.execute(
            "INSERT INTO cursors(key,value) VALUES(?,?) ON CONFLICT(key)
            DO UPDATE SET value=excluded.value WHERE cursors.value <> excluded.value",
            params![key, cursor],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    pub fn events(&self, from: i64, to: i64, limit: usize) -> Result<Vec<UsageEvent>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT data FROM events WHERE at_ms>=? AND at_ms<?
            ORDER BY at_ms DESC, machine, source, id LIMIT ?",
            )
            .map_err(db)?;
        let data = stmt
            .query_map(params![from, to, limit], |row| row.get::<_, String>(0))
            .map_err(db)?;
        data.map(|r| {
            serde_json::from_str(&r.map_err(db)?).map_err(|_| "invalid stored usage event".into())
        })
        .collect()
    }
}
