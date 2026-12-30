use std::fs::File;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

const SCHEMA_VERSION: i64 = 1;

pub struct Ledger {
    pub(super) conn: Connection,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self, String> {
        secure(path)?;
        let mut conn = Connection::open(path).map_err(db)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db)?;
        let tx = conn.transaction().map_err(db)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(db)?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "ledger schema {version} is newer than supported {SCHEMA_VERSION}"
            ));
        }
        if version < SCHEMA_VERSION {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS events(machine TEXT, source TEXT, id TEXT, at_ms INTEGER, data TEXT, PRIMARY KEY(machine, source, id));
                CREATE INDEX IF NOT EXISTS events_at_ms_idx ON events(at_ms);
                CREATE TABLE IF NOT EXISTS cursors(key TEXT PRIMARY KEY, value TEXT);
                CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY, enabled INTEGER, retention_days INTEGER);
                INSERT OR IGNORE INTO settings(id, enabled, retention_days) VALUES(1, 1, 90);
                PRAGMA user_version = 1;",
            )
            .map_err(db)?;
        }
        tx.commit().map_err(db)?;
        Ok(Self { conn })
    }
}

fn db(err: rusqlite::Error) -> String {
    err.to_string()
}

fn io(err: std::io::Error) -> String {
    err.to_string()
}

#[cfg(unix)]
fn secure(path: &Path) -> Result<(), String> {
    use std::fs::Permissions;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = File::options()
        .create(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(io)?;
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(io)
}

#[cfg(not(unix))]
fn secure(path: &Path) -> Result<(), String> {
    File::options()
        .create(true)
        .write(true)
        .open(path)
        .map(|_| ())
        .map_err(io)
}
