use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, Transaction, params};

use crate::{Data, Session, StoreError, StoredMessage, beside};

pub(crate) const SCHEMA: u32 = 2;
const HEADER: &[u8] = b"SQLite format 3\0";
const BACKUP_AGE: Duration = Duration::from_hours(24);
const TABLES: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    head TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    session TEXT NOT NULL,
    position INTEGER NOT NULL,
    body TEXT NOT NULL,
    UNIQUE (session, position)
);
";

pub(crate) enum Found {
    Missing,
    Damaged(String),
    Legacy(Data),
    Database(Connection, Data),
}

enum Fault {
    Damaged(String),
    Unavailable(String),
}

impl From<rusqlite::Error> for Fault {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(
                ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::CannotOpen
                | ErrorCode::PermissionDenied
                | ErrorCode::SystemIoFailure
                | ErrorCode::DiskFull,
            ) => Self::Unavailable(error.to_string()),
            _ => Self::Damaged(error.to_string()),
        }
    }
}

fn query(error: &impl std::fmt::Display) -> StoreError {
    StoreError::Query(error.to_string())
}

fn opening(error: &impl std::fmt::Display) -> StoreError {
    StoreError::Open(error.to_string())
}

fn number(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn legacy_copy(path: &Path) -> PathBuf {
    path.with_extension("before-sqlite.json")
}

pub(crate) fn inspect(path: &Path) -> Result<Found, StoreError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Found::Missing),
        Err(error) => return Err(opening(&error)),
    };
    if !bytes.starts_with(HEADER) {
        return Ok(match serde_json::from_slice::<Data>(&bytes) {
            Ok(data) => Found::Legacy(data),
            Err(error) => Found::Damaged(error.to_string()),
        });
    }
    drop(bytes);
    match connect(path).and_then(|connection| read(&connection).map(|data| (connection, data))) {
        Ok((connection, data)) => Ok(Found::Database(connection, data)),
        Err(Fault::Damaged(message)) => Ok(Found::Damaged(message)),
        Err(Fault::Unavailable(message)) => Err(StoreError::Open(message)),
    }
}

fn connect(path: &Path) -> Result<Connection, Fault> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(2))?;
    connection.pragma_update(None, "secure_delete", true)?;
    Ok(connection)
}

fn read(connection: &Connection) -> Result<Data, Fault> {
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let changes: i64 =
        connection.query_row("SELECT value FROM meta WHERE key = 'changes'", [], |row| {
            row.get(0)
        })?;
    let damaged = |error: serde_json::Error| Fault::Damaged(error.to_string());
    let mut messages: HashMap<String, Vec<Arc<StoredMessage>>> = HashMap::new();
    let mut statement =
        connection.prepare("SELECT session, body FROM messages ORDER BY session, position")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        let message = serde_json::from_str(row.get_ref(1)?.as_str().unwrap_or_default());
        messages
            .entry(session)
            .or_default()
            .push(Arc::new(message.map_err(damaged)?));
    }
    let mut statement = connection.prepare("SELECT id, head FROM sessions ORDER BY seq")?;
    let mut rows = statement.query([])?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let mut session: Session =
            serde_json::from_str(row.get_ref(1)?.as_str().unwrap_or_default()).map_err(damaged)?;
        session.messages = messages.remove(&id).unwrap_or_default();
        sessions.push(Arc::new(session));
    }
    let mut statement =
        connection.prepare("SELECT substr(key, 7), value FROM meta WHERE key LIKE 'spent:%'")?;
    let mut rows = statement.query([])?;
    let mut spent = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let hour: String = row.get(0)?;
        let cost: i64 = row.get(1)?;
        if let (Ok(hour), Ok(cost)) = (hour.parse(), u64::try_from(cost)) {
            spent.insert(hour, cost);
        }
    }
    Ok(Data {
        version,
        spent,
        sessions,
        changes: u64::try_from(changes).unwrap_or_default(),
        ..Data::default()
    })
}

pub(crate) fn create(path: &Path, data: &mut Data) -> Result<Connection, StoreError> {
    let temporary = beside(path, ".tmp");
    if temporary.exists() {
        std::fs::remove_file(&temporary).map_err(|error| opening(&error))?;
    }
    let mut seen = HashSet::new();
    data.sessions.retain(|entry| seen.insert(entry.id.clone()));
    data.version = SCHEMA;
    let mut connection = connect(&temporary).map_err(fault)?;
    connection
        .execute_batch(TABLES)
        .and_then(|()| connection.pragma_update(None, "user_version", SCHEMA))
        .map_err(|error| opening(&error))?;
    write(&mut connection, data, &Data::default())?;
    let kept = read(&connection).map_err(fault)?;
    let shape = |data: &Data| -> Vec<(String, usize)> {
        data.sessions
            .iter()
            .map(|entry| (entry.id.clone(), entry.messages.len()))
            .collect()
    };
    if shape(&kept) != shape(data) {
        return Err(StoreError::Open(
            "the new session database did not match the old session file, which was left untouched"
                .to_owned(),
        ));
    }
    connection.close().map_err(|(_, error)| opening(&error))?;
    if path.exists() {
        std::fs::copy(path, legacy_copy(path)).map_err(|error| opening(&error))?;
    }
    std::fs::rename(&temporary, path).map_err(|error| opening(&error))?;
    connect(path).map_err(fault)
}

fn fault(fault: Fault) -> StoreError {
    match fault {
        Fault::Damaged(message) | Fault::Unavailable(message) => StoreError::Open(message),
    }
}

pub(crate) fn prepare(connection: &Connection) -> Result<(), StoreError> {
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .and_then(|()| connection.pragma_update(None, "synchronous", "NORMAL"))
        .map_err(|error| opening(&error))
}

pub(crate) fn write(
    connection: &mut Connection,
    data: &Data,
    previous: &Data,
) -> Result<(), StoreError> {
    let transaction = connection.transaction().map_err(|error| query(&error))?;
    let mut before: HashMap<&str, &Arc<Session>> = previous
        .sessions
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    for entry in &data.sessions {
        let old = before.remove(entry.id.as_str());
        let same = old.is_some_and(|old| Arc::ptr_eq(old, entry));
        if !same || data.unsaved.contains(&entry.id) {
            write_session(&transaction, entry, old.map(|old| old.messages.as_slice()))?;
        }
    }
    for id in before.into_keys() {
        transaction
            .execute("DELETE FROM messages WHERE session = ?1", [id])
            .and_then(|_| transaction.execute("DELETE FROM sessions WHERE id = ?1", [id]))
            .map_err(|error| query(&error))?;
    }
    if data.spent_changed {
        transaction
            .execute("DELETE FROM meta WHERE key LIKE 'spent:%'", [])
            .map_err(|error| query(&error))?;
        for (hour, cost) in &data.spent {
            transaction
                .execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                    params![
                        format!("spent:{hour}"),
                        i64::try_from(*cost).unwrap_or(i64::MAX)
                    ],
                )
                .map_err(|error| query(&error))?;
        }
    }
    transaction
        .execute(
            "INSERT INTO meta (key, value) VALUES ('changes', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [i64::try_from(data.changes).unwrap_or(i64::MAX)],
        )
        .and_then(|_| transaction.commit())
        .map_err(|error| query(&error))
}

fn write_session(
    transaction: &Transaction<'_>,
    entry: &Session,
    old: Option<&[Arc<StoredMessage>]>,
) -> Result<(), StoreError> {
    let head = serde_json::to_string(entry).map_err(|error| query(&error))?;
    transaction
        .prepare_cached(
            "INSERT INTO sessions (id, head) VALUES (?1, ?2)
             ON CONFLICT (id) DO UPDATE SET head = excluded.head",
        )
        .and_then(|mut statement| statement.execute(params![entry.id, head]))
        .map_err(|error| query(&error))?;
    let old = old.unwrap_or_default();
    for (position, message) in entry.messages.iter().enumerate() {
        if old
            .get(position)
            .is_some_and(|old| Arc::ptr_eq(old, message))
        {
            continue;
        }
        let body = serde_json::to_string(message).map_err(|error| query(&error))?;
        transaction
            .prepare_cached(
                "INSERT INTO messages (session, position, body) VALUES (?1, ?2, ?3)
                 ON CONFLICT (session, position) DO UPDATE SET body = excluded.body",
            )
            .and_then(|mut statement| statement.execute(params![entry.id, number(position), body]))
            .map_err(|error| query(&error))?;
    }
    if old.len() > entry.messages.len() {
        transaction
            .execute(
                "DELETE FROM messages WHERE session = ?1 AND position >= ?2",
                params![entry.id, number(entry.messages.len())],
            )
            .map_err(|error| query(&error))?;
    }
    Ok(())
}

pub(crate) fn backup_is_old(path: &Path) -> bool {
    std::fs::metadata(beside(path, ".bak"))
        .and_then(|metadata| metadata.modified())
        .map_or(true, |modified| {
            modified.elapsed().is_ok_and(|age| age > BACKUP_AGE)
        })
}

pub(crate) fn refresh_backup(connection: &Connection, path: &Path) -> Result<(), StoreError> {
    let fresh = beside(path, ".bak.tmp");
    if fresh.exists() {
        std::fs::remove_file(&fresh).map_err(|error| query(&error))?;
    }
    connection
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .and_then(|()| connection.execute("VACUUM INTO ?1", [fresh.to_string_lossy()]))
        .map_err(|error| query(&error))?;
    std::fs::rename(&fresh, beside(path, ".bak")).map_err(|error| query(&error))
}
