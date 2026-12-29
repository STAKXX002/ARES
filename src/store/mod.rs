//! Local storage for scan history, in ARES's own SQLite database.
//!
//! This is the only place ARES writes, and it writes only to its own
//! database file. The database holds repository paths and Git state, so the
//! directory is created private (0700) and the file is restricted to its
//! owner (0600).
//!
//! The schema is versioned with SQLite's `user_version`. Opening a database
//! written by a newer ARES is refused rather than risking corruption.

use crate::repo::{RepoReport, RepoState};
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ordered migrations. Entry `i` upgrades the schema from version `i` to
/// `i + 1`. Never edit an existing entry once released; append a new one.
const MIGRATIONS: &[&str] = &[
    // Version 1: scans and per-repository snapshots.
    "
    CREATE TABLE scans (
        id         INTEGER PRIMARY KEY,
        started_at INTEGER NOT NULL,
        repo_count INTEGER NOT NULL
    );

    CREATE TABLE repo_snapshots (
        scan_id       INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
        path          TEXT    NOT NULL,
        name          TEXT    NOT NULL,
        error         TEXT,
        branch        TEXT,
        detached      INTEGER,
        unborn        INTEGER,
        upstream      TEXT,
        ahead         INTEGER,
        behind        INTEGER,
        staged        INTEGER,
        unstaged      INTEGER,
        untracked     INTEGER,
        conflicted    INTEGER,
        changed_files INTEGER,
        PRIMARY KEY (scan_id, path)
    ) WITHOUT ROWID;

    CREATE INDEX idx_snapshots_path ON repo_snapshots(path, scan_id);
    ",
    // Version 2: file index catalog and FTS5 text excerpts.
    "
    CREATE TABLE file_scans (
        id          INTEGER PRIMARY KEY,
        started_at  INTEGER NOT NULL,
        finished_at INTEGER,
        root_count  INTEGER NOT NULL,
        file_count  INTEGER NOT NULL
    );

    CREATE TABLE indexed_files (
        id        INTEGER PRIMARY KEY,
        root      TEXT    NOT NULL,
        rel_path  TEXT    NOT NULL,
        size      INTEGER NOT NULL,
        mtime_ns  INTEGER NOT NULL,
        ext       TEXT    NOT NULL,
        hash      INTEGER,
        sensitive INTEGER NOT NULL,
        last_scan INTEGER NOT NULL REFERENCES file_scans(id),
        UNIQUE (root, rel_path)
    );

    CREATE INDEX idx_files_size ON indexed_files(size) WHERE sensitive = 0;
    CREATE INDEX idx_files_root_scan ON indexed_files(root, last_scan);

    CREATE TABLE file_excerpts (
        file_id INTEGER PRIMARY KEY REFERENCES indexed_files(id) ON DELETE CASCADE,
        content TEXT NOT NULL
    );

    CREATE VIRTUAL TABLE file_excerpts_fts USING fts5(
        content,
        content='file_excerpts',
        content_rowid='file_id',
        tokenize='unicode61'
    );

    CREATE TRIGGER file_excerpts_ai AFTER INSERT ON file_excerpts BEGIN
        INSERT INTO file_excerpts_fts(rowid, content) VALUES (new.file_id, new.content);
    END;

    CREATE TRIGGER file_excerpts_ad AFTER DELETE ON file_excerpts BEGIN
        INSERT INTO file_excerpts_fts(file_excerpts_fts, rowid, content)
        VALUES ('delete', old.file_id, old.content);
    END;

    CREATE TRIGGER file_excerpts_au AFTER UPDATE ON file_excerpts BEGIN
        INSERT INTO file_excerpts_fts(file_excerpts_fts, rowid, content)
        VALUES ('delete', old.file_id, old.content);
        INSERT INTO file_excerpts_fts(rowid, content) VALUES (new.file_id, new.content);
    END;
    ",
    // Version 3: standalone per-repository next-step notes (never pruned with scans).
    "
    CREATE TABLE repo_notes (
        path       TEXT    PRIMARY KEY,
        note       TEXT    NOT NULL,
        updated_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    ",
    // Version 4: persistent desktop alert episodes (survives restarts and pruning).
    "
    CREATE TABLE alert_state (
        path       TEXT    NOT NULL,
        kind       TEXT    NOT NULL,
        first_seen INTEGER NOT NULL,
        alerted_at INTEGER,
        PRIMARY KEY (path, kind)
    ) WITHOUT ROWID;
    ",
    // Version 5: standalone parked repositories (deliberately on hold).
    "
    CREATE TABLE parked_repos (
        path      TEXT    PRIMARY KEY,
        parked_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    ",
];

/// Maximum number of characters allowed in a repository next-step note.
pub const MAX_NOTE_CHARS: usize = 200;

/// Canonical string key for matching notes to repositories across symlinks.
/// Falls back to `path` if canonicalization fails (for example, a removed directory).
pub fn canonical_repo_key(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Newest schema version this build understands.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// How many scans are kept before the oldest are deleted.
pub const MAX_SCANS: usize = 1000;

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    Sqlite(rusqlite::Error),
    /// The database was written by a newer version of ARES.
    NewerSchema {
        found: i64,
        supported: i64,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "storage i/o error: {e}"),
            StoreError::Sqlite(e) => write!(f, "database error: {e}"),
            StoreError::NewerSchema { found, supported } => write!(
                f,
                "database schema version {found} is newer than this ares supports ({supported}); upgrade ares"
            ),
        }
    }
}

impl Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

/// A saved per-repository next-step note with its last-updated timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoNote {
    pub text: String,
    pub updated_at: u64,
}

/// Persisted alert episode row for `ares watch` desktop alerts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertRow {
    pub path: String,
    pub kind: String,
    pub first_seen: u64,
    pub alerted_at: Option<u64>,
}

/// A recorded scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRecord {
    pub id: i64,
    /// Seconds since the Unix epoch.
    pub started_at: u64,
    pub repo_count: usize,
}

/// A recorded scan paired with its per-repository snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanWithReports {
    pub scan: ScanRecord,
    pub reports: Vec<RepoReport>,
}

/// Existing metadata row for incremental indexing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingFile {
    pub id: i64,
    pub size: i64,
    pub mtime_ns: i64,
    pub sensitive: bool,
}

/// File metadata and optional excerpt to upsert during indexing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUpsert {
    pub rel_path: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub ext: String,
    pub sensitive: bool,
    pub excerpt: Option<String>,
}

/// File needing a 64-bit content hash for duplicate pre-filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileToHash {
    pub id: i64,
    pub root: String,
    pub rel_path: String,
    pub size: u64,
}

/// One matching row returned by `ares files search`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSearchHit {
    pub root: String,
    pub rel_path: String,
    pub size: u64,
    pub ext: String,
    pub snippet: Option<String>,
}

/// Candidate duplicate files sharing `(size, hash)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateCandidateGroup {
    pub size: u64,
    pub hash: u64,
    pub paths: Vec<(String, String)>,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (creating if needed) the database at `path` and bring its
    /// schema up to date.
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                match fs::symlink_metadata(dir) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(StoreError::Io(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "database directory is a symlink",
                        )));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        fs::DirBuilder::new()
                            .recursive(true)
                            .mode(0o700)
                            .create(dir)?;
                    }
                    Err(e) => return Err(StoreError::Io(e)),
                }
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        drop(file);
        let conn = Connection::open(path)?;
        Store::init(conn)
    }

    fn open_existing_conn(path: &Path) -> Result<Option<(Connection, i64)>, StoreError> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                match fs::symlink_metadata(dir) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(StoreError::Io(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "database directory is a symlink",
                        )));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(StoreError::Io(e)),
                }
            }
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(StoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "database path is a symlink",
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StoreError::Io(e)),
        }
        // Verify non-symlink without create/write flags or chmod.
        match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => drop(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StoreError::Io(e)),
        }

        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "trusted_schema", "OFF")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if current < 0 {
            return Err(StoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("corrupt database schema version {current}"),
            )));
        }
        if current > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found: current,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(Some((conn, current)))
    }

    /// Open an existing database strictly read-only, without ever creating,
    /// chmodding, or migrating it. Returns `(store, schema_version)`.
    pub fn open_read_only(path: &Path) -> Result<Option<(Store, i64)>, StoreError> {
        Ok(Store::open_existing_conn(path)?.map(|(conn, ver)| (Store { conn }, ver)))
    }

    /// Open the database only if it already exists. Used by read-only
    /// commands so that merely looking never creates files or modifies
    /// permissions/bytes when the schema is already current.
    pub fn open_existing(path: &Path) -> Result<Option<Store>, StoreError> {
        let Some((conn, current)) = Store::open_existing_conn(path)? else {
            return Ok(None);
        };
        if current == SCHEMA_VERSION {
            return Ok(Some(Store { conn }));
        }
        // Older schema: drop read-only handle and upgrade ARES's own database
        // without ever creating a new file.
        drop(conn);
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => drop(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StoreError::Io(e)),
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Store::init(conn).map(Some)
    }

    /// Return the saved note for `path` (matched by canonical path), if any.
    pub fn get_note(&self, path: &Path) -> Result<Option<String>, StoreError> {
        let key = canonical_repo_key(path);
        match self.conn.query_row(
            "SELECT note FROM repo_notes WHERE path = ?1",
            params![key],
            |r| r.get(0),
        ) {
            Ok(note) => Ok(Some(note)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(StoreError::Sqlite(e)),
        }
    }

    /// Load all saved notes with timestamps, keyed by canonical repository path.
    pub fn load_notes(&self) -> Result<HashMap<String, RepoNote>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, note, updated_at FROM repo_notes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (raw_path, text, updated_at) = row?;
            out.insert(
                canonical_repo_key(Path::new(&raw_path)),
                RepoNote {
                    text,
                    updated_at: updated_at.max(0) as u64,
                },
            );
        }
        Ok(out)
    }

    /// Save or replace the note for `path` (keyed by canonical path).
    pub fn set_note(&mut self, path: &Path, note: &str, at: u64) -> Result<(), StoreError> {
        let key = canonical_repo_key(path);
        self.conn.execute(
            "INSERT INTO repo_notes (path, note, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET note = excluded.note, updated_at = excluded.updated_at",
            params![key, note, at as i64],
        )?;
        Ok(())
    }

    /// Delete the note for `path` (keyed by canonical path). Returns true if a note existed.
    pub fn clear_note(&mut self, path: &Path) -> Result<bool, StoreError> {
        let key = canonical_repo_key(path);
        let changed = self
            .conn
            .execute("DELETE FROM repo_notes WHERE path = ?1", params![key])?;
        Ok(changed > 0)
    }

    /// Load all persisted desktop alert state rows.
    pub fn load_alert_state(&self) -> Result<Vec<AlertRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, kind, first_seen, alerted_at FROM alert_state")?;
        let rows = stmt.query_map([], |r| {
            let first: i64 = r.get(2)?;
            let alerted: Option<i64> = r.get(3)?;
            Ok(AlertRow {
                path: r.get(0)?,
                kind: r.get(1)?,
                first_seen: first.max(0) as u64,
                alerted_at: alerted.map(|v| v.max(0) as u64),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Apply newly opened and resolved alert episodes in one transaction.
    pub fn apply_alert_updates(
        &mut self,
        upserts: &[(String, &str, u64)],
        deletes: &[(String, &str)],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for (path, kind, first_seen) in upserts {
            tx.execute(
                "INSERT INTO alert_state (path, kind, first_seen, alerted_at)
                 VALUES (?1, ?2, ?3, NULL)
                 ON CONFLICT(path, kind) DO NOTHING",
                params![path, kind, *first_seen as i64],
            )?;
        }
        for (path, kind) in deletes {
            tx.execute(
                "DELETE FROM alert_state WHERE path = ?1 AND kind = ?2",
                params![path, kind],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mark alert episodes as notified after `notify-send` succeeds.
    pub fn mark_alerts_sent(
        &mut self,
        items: &[(String, &str)],
        at: u64,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for (path, kind) in items {
            tx.execute(
                "UPDATE alert_state SET alerted_at = ?3 WHERE path = ?1 AND kind = ?2",
                params![path, kind, at as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Return all parked repository keys (canonical paths).
    pub fn load_parked(&self) -> Result<std::collections::HashSet<String>, StoreError> {
        let mut stmt = self.conn.prepare("SELECT path FROM parked_repos")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = std::collections::HashSet::new();
        for row in rows {
            out.insert(canonical_repo_key(Path::new(&row?)));
        }
        Ok(out)
    }

    /// Return whether `path` is parked (matched by canonical path).
    pub fn is_parked(&self, path: &Path) -> Result<bool, StoreError> {
        let key = canonical_repo_key(path);
        match self.conn.query_row(
            "SELECT 1 FROM parked_repos WHERE path = ?1",
            params![key],
            |_| Ok(()),
        ) {
            Ok(()) => Ok(true),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
            Err(e) => Err(StoreError::Sqlite(e)),
        }
    }

    /// Mark `path` as parked (canonical path). Returns true if newly parked.
    pub fn park_repo(&mut self, path: &Path, at: u64) -> Result<bool, StoreError> {
        let key = canonical_repo_key(path);
        let changed = self.conn.execute(
            "INSERT INTO parked_repos (path, parked_at) VALUES (?1, ?2)
             ON CONFLICT(path) DO NOTHING",
            params![key, at as i64],
        )?;
        Ok(changed > 0)
    }

    /// Remove `path` from parked repositories. Returns true if it was parked.
    pub fn unpark_repo(&mut self, path: &Path) -> Result<bool, StoreError> {
        let key = canonical_repo_key(path);
        let changed = self
            .conn
            .execute("DELETE FROM parked_repos WHERE path = ?1", params![key])?;
        Ok(changed > 0)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Store, StoreError> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Store, StoreError> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "trusted_schema", "OFF")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Store { conn })
    }

    /// Schema version of the open database.
    #[cfg(test)]
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Record a scan and its per-repository snapshots in one transaction,
    /// keeping only the newest `MAX_SCANS` scans.
    pub fn record_scan(
        &mut self,
        at: u64,
        reports: &[RepoReport],
    ) -> Result<ScanRecord, StoreError> {
        self.record_scan_keeping(at, reports, MAX_SCANS)
    }

    pub fn record_scan_keeping(
        &mut self,
        at: u64,
        reports: &[RepoReport],
        keep: usize,
    ) -> Result<ScanRecord, StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO scans (started_at, repo_count) VALUES (?1, ?2)",
            params![at as i64, reports.len() as i64],
        )?;
        let id = tx.last_insert_rowid();

        {
            let mut insert = tx.prepare(
                "INSERT INTO repo_snapshots (
                    scan_id, path, name, error, branch, detached, unborn, upstream,
                    ahead, behind, staged, unstaged, untracked, conflicted, changed_files
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(scan_id, path) DO NOTHING",
            )?;
            for r in reports {
                let path = r.path.to_string_lossy();
                match &r.state {
                    Err(e) => {
                        insert.execute(params![
                            id,
                            path,
                            r.name,
                            e,
                            None::<String>,
                            None::<bool>,
                            None::<bool>,
                            None::<String>,
                            None::<i64>,
                            None::<i64>,
                            None::<i64>,
                            None::<i64>,
                            None::<i64>,
                            None::<i64>,
                            None::<i64>
                        ])?;
                    }
                    Ok(s) => {
                        insert.execute(params![
                            id,
                            path,
                            r.name,
                            None::<String>,
                            s.branch,
                            s.detached,
                            s.unborn,
                            s.upstream,
                            s.ahead.map(i64::from),
                            s.behind.map(i64::from),
                            s.staged as i64,
                            s.unstaged as i64,
                            s.untracked as i64,
                            s.conflicted as i64,
                            s.changed_files as i64
                        ])?;
                    }
                }
            }
        }

        // Retention: delete everything older than the newest `keep` scans.
        // Snapshots go with them through ON DELETE CASCADE.
        tx.execute(
            "DELETE FROM scans WHERE id <= (
                 SELECT id FROM scans ORDER BY id DESC LIMIT 1 OFFSET ?1
             )",
            params![keep as i64],
        )?;
        tx.commit()?;

        Ok(ScanRecord {
            id,
            started_at: at,
            repo_count: reports.len(),
        })
    }

    /// The most recently recorded scan, if any.
    pub fn latest_scan(&self) -> Result<Option<ScanRecord>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, started_at, repo_count FROM scans ORDER BY id DESC LIMIT 1")?;
        let mut rows = stmt.query([])?;
        match rows.next()? {
            None => Ok(None),
            Some(row) => Ok(Some(ScanRecord {
                id: row.get(0)?,
                started_at: row.get::<_, i64>(1)? as u64,
                repo_count: row.get::<_, i64>(2)? as usize,
            })),
        }
    }

    /// The most recent scans, newest first.
    pub fn recent_scans(&self, limit: usize) -> Result<Vec<ScanRecord>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, started_at, repo_count FROM scans ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok(ScanRecord {
                id: row.get(0)?,
                started_at: row.get::<_, i64>(1)? as u64,
                repo_count: row.get::<_, i64>(2)? as usize,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The repository snapshots of one scan, ordered by path, rebuilt as the
    /// same report type the live scan produces.
    pub fn scan_reports(&self, scan_id: i64) -> Result<Vec<RepoReport>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT path, name, error, branch, detached, unborn, upstream, ahead, behind,
                    staged, unstaged, untracked, conflicted, changed_files
             FROM repo_snapshots WHERE scan_id = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([scan_id], |r| decode_report_at(r, 0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Recorded scans with `started_at >= since_secs`, ordered newest first.
    pub fn scans_since(&self, since_secs: u64) -> Result<Vec<ScanRecord>, StoreError> {
        let min_ts = i64::try_from(since_secs).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT id, started_at, repo_count
             FROM scans
             WHERE started_at >= ?1
             ORDER BY started_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([min_ts], |row| {
            Ok(ScanRecord {
                id: row.get(0)?,
                started_at: row.get::<_, i64>(1)?.max(0) as u64,
                repo_count: row.get::<_, i64>(2)?.max(0) as usize,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Recorded scans with `started_at >= since_secs` paired with every snapshot,
    /// ordered newest scan first and snapshots by path.
    pub fn snapshots_since(&self, since_secs: u64) -> Result<Vec<ScanWithReports>, StoreError> {
        let min_ts = i64::try_from(since_secs).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.started_at, s.repo_count,
                    r.path, r.name, r.error, r.branch, r.detached, r.unborn,
                    r.upstream, r.ahead, r.behind, r.staged, r.unstaged,
                    r.untracked, r.conflicted, r.changed_files
             FROM scans s
             LEFT JOIN repo_snapshots r ON r.scan_id = s.id
             WHERE s.started_at >= ?1
             ORDER BY s.started_at DESC, s.id DESC, r.path ASC",
        )?;
        let mut rows = stmt.query([min_ts])?;
        let mut out: Vec<ScanWithReports> = Vec::new();
        while let Some(r) = rows.next()? {
            let scan_id: i64 = r.get(0)?;
            let started_at = r.get::<_, i64>(1)?.max(0) as u64;
            let repo_count = r.get::<_, i64>(2)?.max(0) as usize;
            let report = match r.get::<_, Option<String>>(3)? {
                Some(_) => Some(decode_report_at(r, 3)?),
                None => None,
            };
            match out.last_mut() {
                Some(entry) if entry.scan.id == scan_id => {
                    if let Some(rep) = report {
                        entry.reports.push(rep);
                    }
                }
                _ => out.push(ScanWithReports {
                    scan: ScanRecord {
                        id: scan_id,
                        started_at,
                        repo_count,
                    },
                    reports: report.into_iter().collect(),
                }),
            }
        }
        Ok(out)
    }

    /// Number of snapshot rows stored for a scan.
    #[cfg(test)]
    pub fn snapshot_count(&self, scan_id: i64) -> Result<usize, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM repo_snapshots WHERE scan_id = ?1",
            params![scan_id],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    #[cfg(test)]
    pub fn scan_count(&self) -> Result<usize, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM scans", [], |r| r.get::<_, i64>(0))?
            as usize)
    }

    pub fn has_file_index(&self) -> Result<bool, StoreError> {
        let has: i64 = self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM file_scans)", [], |r| r.get(0))?;
        Ok(has != 0)
    }

    pub fn start_file_scan(
        &mut self,
        started_at: u64,
        root_count: usize,
    ) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO file_scans (started_at, root_count, file_count) VALUES (?1, ?2, 0)",
            params![started_at as i64, root_count as i64],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_file_scan(
        &mut self,
        scan_id: i64,
        finished_at: u64,
        file_count: usize,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE file_scans SET finished_at = ?1, file_count = ?2 WHERE id = ?3",
            params![finished_at as i64, file_count as i64, scan_id],
        )?;
        Ok(())
    }

    pub fn load_root_files(&self, root: &str) -> Result<HashMap<String, ExistingFile>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, rel_path, size, mtime_ns, sensitive FROM indexed_files WHERE root = ?1",
        )?;
        let mut rows = stmt.query([root])?;
        let mut out = HashMap::new();
        while let Some(r) = rows.next()? {
            let rel_path: String = r.get(1)?;
            out.insert(
                rel_path,
                ExistingFile {
                    id: r.get(0)?,
                    size: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    sensitive: r.get::<_, i64>(4)? != 0,
                },
            );
        }
        Ok(out)
    }

    pub fn commit_index_batch(
        &mut self,
        root: &str,
        scan_id: i64,
        seen_ids: &[i64],
        upserts: &[FileUpsert],
    ) -> Result<(), StoreError> {
        if seen_ids.is_empty() && upserts.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        if !seen_ids.is_empty() {
            let mut mark = tx.prepare("UPDATE indexed_files SET last_scan = ?1 WHERE id = ?2")?;
            for &id in seen_ids {
                mark.execute(params![scan_id, id])?;
            }
        }
        if !upserts.is_empty() {
            let mut upsert = tx.prepare(
                "INSERT INTO indexed_files (
                    root, rel_path, size, mtime_ns, ext, hash, sensitive, last_scan
                 ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7)
                 ON CONFLICT(root, rel_path) DO UPDATE SET
                    size = excluded.size,
                    mtime_ns = excluded.mtime_ns,
                    ext = excluded.ext,
                    hash = NULL,
                    sensitive = excluded.sensitive,
                    last_scan = excluded.last_scan
                 RETURNING id",
            )?;
            let mut put_excerpt = tx.prepare(
                "INSERT INTO file_excerpts (file_id, content) VALUES (?1, ?2)
                 ON CONFLICT(file_id) DO UPDATE SET content = excluded.content",
            )?;
            let mut del_excerpt = tx.prepare("DELETE FROM file_excerpts WHERE file_id = ?1")?;

            for u in upserts {
                let file_id: i64 = upsert.query_row(
                    params![
                        root,
                        u.rel_path,
                        u.size,
                        u.mtime_ns,
                        u.ext,
                        i64::from(u.sensitive),
                        scan_id,
                    ],
                    |r| r.get(0),
                )?;
                match &u.excerpt {
                    Some(text) if !u.sensitive => {
                        put_excerpt.execute(params![file_id, text])?;
                    }
                    _ => {
                        del_excerpt.execute([file_id])?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn prune_missing_files(&mut self, root: &str, scan_id: i64) -> Result<usize, StoreError> {
        let deleted = self.conn.execute(
            "DELETE FROM indexed_files WHERE root = ?1 AND last_scan != ?2",
            params![root, scan_id],
        )?;
        Ok(deleted)
    }

    pub fn duplicate_size_candidates(
        &self,
        max_hash_bytes: u64,
    ) -> Result<Vec<FileToHash>, StoreError> {
        let max_bytes = i64::try_from(max_hash_bytes).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT id, root, rel_path, size
             FROM indexed_files
             WHERE sensitive = 0
               AND hash IS NULL
               AND size > 0
               AND size <= ?1
               AND size IN (
                   SELECT size FROM indexed_files
                   WHERE sensitive = 0 AND size > 0 AND size <= ?1
                   GROUP BY size HAVING COUNT(*) > 1
               )
             ORDER BY size, root, rel_path",
        )?;
        let rows = stmt.query_map([max_bytes], |r| {
            Ok(FileToHash {
                id: r.get(0)?,
                root: r.get(1)?,
                rel_path: r.get(2)?,
                size: r.get::<_, i64>(3)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn set_file_hashes(&mut self, hashes: &[(i64, u64)]) -> Result<(), StoreError> {
        if hashes.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare("UPDATE indexed_files SET hash = ?1 WHERE id = ?2")?;
            for &(id, hash) in hashes {
                stmt.execute(params![hash as i64, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn search_files(
        &self,
        query: &str,
        ext: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FileSearchHit>, StoreError> {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let like_pattern = format!("%{}%", escape_like(q));
        let fts = fts5_query(q);

        let mut hits = Vec::new();
        if let Some(fts_q) = fts {
            let mut stmt = self.conn.prepare(
                "SELECT f.root, f.rel_path, f.size, f.ext,
                        COALESCE(
                            (SELECT snippet(file_excerpts_fts, 0, '', '', '...', 12)
                             FROM file_excerpts_fts
                             WHERE file_excerpts_fts MATCH ?1 AND rowid = f.id),
                            ''
                        ) AS snip
                 FROM indexed_files f
                 WHERE f.sensitive = 0
                   AND (?2 IS NULL OR f.ext = ?2)
                   AND (
                       f.id IN (SELECT rowid FROM file_excerpts_fts WHERE file_excerpts_fts MATCH ?1)
                       OR f.rel_path LIKE ?3 ESCAPE '\\'
                   )
                 ORDER BY (snip != '') DESC, f.root ASC, f.rel_path ASC
                 LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![fts_q, ext, like_pattern, limit as i64], |r| {
                let snip: String = r.get(4)?;
                Ok(FileSearchHit {
                    root: r.get(0)?,
                    rel_path: r.get(1)?,
                    size: r.get::<_, i64>(2)?.max(0) as u64,
                    ext: r.get(3)?,
                    snippet: if snip.is_empty() { None } else { Some(snip) },
                })
            })?;
            for row in rows {
                hits.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT root, rel_path, size, ext
                 FROM indexed_files
                 WHERE sensitive = 0
                   AND (?1 IS NULL OR ext = ?1)
                   AND rel_path LIKE ?2 ESCAPE '\\'
                 ORDER BY root ASC, rel_path ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![ext, like_pattern, limit as i64], |r| {
                Ok(FileSearchHit {
                    root: r.get(0)?,
                    rel_path: r.get(1)?,
                    size: r.get::<_, i64>(2)?.max(0) as u64,
                    ext: r.get(3)?,
                    snippet: None,
                })
            })?;
            for row in rows {
                hits.push(row?);
            }
        }
        Ok(hits)
    }

    pub fn duplicate_hash_groups(
        &self,
        min_size: u64,
    ) -> Result<Vec<DuplicateCandidateGroup>, StoreError> {
        let min_bytes = i64::try_from(min_size).unwrap_or(i64::MAX);
        let mut groups: Vec<DuplicateCandidateGroup> = Vec::new();

        let mut stmt = self.conn.prepare(
            "SELECT size, hash, root, rel_path
             FROM indexed_files
             WHERE sensitive = 0
               AND size >= ?1
               AND size > 0
               AND hash IS NOT NULL
               AND (size, hash) IN (
                   SELECT size, hash FROM indexed_files
                   WHERE sensitive = 0 AND size >= ?1 AND size > 0 AND hash IS NOT NULL
                   GROUP BY size, hash HAVING COUNT(*) > 1
               )
             ORDER BY size DESC, hash ASC, root ASC, rel_path ASC",
        )?;
        let mut rows = stmt.query([min_bytes])?;
        while let Some(r) = rows.next()? {
            let size = r.get::<_, i64>(0)?.max(0) as u64;
            let hash = r.get::<_, i64>(1)? as u64;
            let root: String = r.get(2)?;
            let rel_path: String = r.get(3)?;
            match groups.last_mut() {
                Some(g) if g.size == size && g.hash == hash => g.paths.push((root, rel_path)),
                _ => groups.push(DuplicateCandidateGroup {
                    size,
                    hash,
                    paths: vec![(root, rel_path)],
                }),
            }
        }

        if min_size == 0 {
            let mut zstmt = self.conn.prepare(
                "SELECT root, rel_path FROM indexed_files
                 WHERE sensitive = 0 AND size = 0
                 ORDER BY root ASC, rel_path ASC",
            )?;
            let zrows =
                zstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let zero_paths: Vec<(String, String)> = zrows.collect::<Result<Vec<_>, _>>()?;
            if zero_paths.len() >= 2 {
                groups.push(DuplicateCandidateGroup {
                    size: 0,
                    hash: 0,
                    paths: zero_paths,
                });
            }
        }

        Ok(groups)
    }
}

fn decode_report_at(r: &rusqlite::Row<'_>, base: usize) -> rusqlite::Result<RepoReport> {
    let path: String = r.get(base)?;
    let name: String = r.get(base + 1)?;
    let error: Option<String> = r.get(base + 2)?;
    let count = |offset: usize| -> rusqlite::Result<usize> {
        Ok(r.get::<_, Option<i64>>(base + offset)?.unwrap_or(0).max(0) as usize)
    };
    let state = match error {
        Some(e) => Err(e),
        None => Ok(RepoState {
            branch: r.get(base + 3)?,
            detached: r.get::<_, Option<bool>>(base + 4)?.unwrap_or(false),
            unborn: r.get::<_, Option<bool>>(base + 5)?.unwrap_or(false),
            upstream: r.get(base + 6)?,
            ahead: r.get::<_, Option<i64>>(base + 7)?.map(|v| v.max(0) as u32),
            behind: r.get::<_, Option<i64>>(base + 8)?.map(|v| v.max(0) as u32),
            staged: count(9)?,
            unstaged: count(10)?,
            untracked: count(11)?,
            conflicted: count(12)?,
            changed_files: count(13)?,
        }),
    };
    Ok(RepoReport {
        path: PathBuf::from(path),
        name,
        state,
    })
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn fts5_query(query: &str) -> Option<String> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

/// Apply any migrations the database has not seen yet, each in its own
/// transaction so a failure leaves the previous version intact.
fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current < 0 {
        return Err(StoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("corrupt database schema version {current}"),
        )));
    }
    if current > SCHEMA_VERSION {
        return Err(StoreError::NewerSchema {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
