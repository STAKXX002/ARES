use super::*;
use crate::repo::{RepoReport, RepoState};
use crate::tests::util::TempDir;
use rusqlite::Connection;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn state(changed: usize, ahead: Option<u32>) -> RepoState {
    RepoState {
        branch: Some("main".into()),
        detached: false,
        unborn: false,
        upstream: ahead.map(|_| "origin/main".to_string()),
        ahead,
        behind: ahead.map(|_| 1),
        staged: 1,
        unstaged: 2,
        untracked: 3,
        conflicted: 0,
        changed_files: changed,
    }
}

fn ok(name: &str, changed: usize, ahead: Option<u32>) -> RepoReport {
    RepoReport::new(&Path::new("/r").join(name), Ok(state(changed, ahead)))
}

fn broken(name: &str) -> RepoReport {
    RepoReport::new(
        &Path::new("/r").join(name),
        Err("not a git repository".into()),
    )
}

#[test]
fn fresh_database_is_at_the_current_schema_version() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 5);
}

#[test]
fn latest_scan_is_none_when_empty() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.latest_scan().unwrap(), None);
}

#[test]
fn record_scan_stores_the_scan_and_every_snapshot() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s
        .record_scan(
            1_000,
            &[ok("a", 0, Some(0)), ok("b", 4, Some(2)), broken("c")],
        )
        .unwrap();
    assert_eq!(rec.repo_count, 3);
    assert_eq!(rec.started_at, 1_000);
    assert_eq!(s.snapshot_count(rec.id).unwrap(), 3);
    assert_eq!(s.latest_scan().unwrap(), Some(rec));
}

#[test]
fn latest_scan_returns_the_newest() {
    let mut s = Store::open_in_memory().unwrap();
    s.record_scan(1, &[ok("a", 0, None)]).unwrap();
    let second = s
        .record_scan(2, &[ok("a", 1, None), ok("b", 0, None)])
        .unwrap();
    let latest = s.latest_scan().unwrap().unwrap();
    assert_eq!(latest, second);
    assert_eq!(latest.repo_count, 2);
}

#[test]
fn snapshot_fields_round_trip() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s.record_scan(5, &[ok("proj", 6, Some(3))]).unwrap();
    type SnapshotRow = (
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    );
    let row: SnapshotRow = s
        .conn
        .query_row(
            "SELECT path, name, error, upstream, ahead, behind, staged, unstaged, untracked, changed_files
             FROM repo_snapshots WHERE scan_id = ?1",
            [rec.id],
            |r| {
                Ok((
                    r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,
                    r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(row.0, "/r/proj");
    assert_eq!(row.1, "proj");
    assert_eq!(row.2, None);
    assert_eq!(row.3.as_deref(), Some("origin/main"));
    assert_eq!(
        (row.4, row.5, row.6, row.7, row.8, row.9),
        (3, 1, 1, 2, 3, 6)
    );
}

#[test]
fn unreadable_repos_store_their_error_and_null_state() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s.record_scan(5, &[broken("bad")]).unwrap();
    let (err, branch, changed): (String, Option<String>, Option<i64>) = s
        .conn
        .query_row(
            "SELECT error, branch, changed_files FROM repo_snapshots WHERE scan_id = ?1",
            [rec.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(err, "not a git repository");
    assert_eq!(branch, None);
    assert_eq!(changed, None);
}

#[test]
fn missing_upstream_is_stored_as_null_not_zero() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s.record_scan(5, &[ok("local", 0, None)]).unwrap();
    let (ahead, behind): (Option<i64>, Option<i64>) = s
        .conn
        .query_row(
            "SELECT ahead, behind FROM repo_snapshots WHERE scan_id = ?1",
            [rec.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((ahead, behind), (None, None));
}

#[test]
fn empty_scan_is_recorded() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s.record_scan(9, &[]).unwrap();
    assert_eq!(rec.repo_count, 0);
    assert_eq!(s.snapshot_count(rec.id).unwrap(), 0);
}

#[test]
fn duplicate_paths_in_one_scan_do_not_fail() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s
        .record_scan(1, &[ok("dup", 1, None), ok("dup", 2, None)])
        .unwrap();
    assert_eq!(s.snapshot_count(rec.id).unwrap(), 1);
}

#[test]
fn unicode_names_round_trip() {
    let mut s = Store::open_in_memory().unwrap();
    let rec = s
        .record_scan(1, &[ok("caf\u{e9}-\u{4e2d}\u{6587}", 0, None)])
        .unwrap();
    let name: String = s
        .conn
        .query_row(
            "SELECT name FROM repo_snapshots WHERE scan_id = ?1",
            [rec.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(name, "caf\u{e9}-\u{4e2d}\u{6587}");
}

#[test]
fn retention_keeps_only_the_newest_scans_and_their_snapshots() {
    let mut s = Store::open_in_memory().unwrap();
    for i in 1..=5u64 {
        s.record_scan_keeping(i, &[ok("a", 0, None), ok("b", 0, None)], 3)
            .unwrap();
    }
    assert_eq!(s.scan_count().unwrap(), 3);
    let latest = s.latest_scan().unwrap().unwrap();
    assert_eq!(latest.started_at, 5);
    let total_rows: i64 = s
        .conn
        .query_row("SELECT COUNT(*) FROM repo_snapshots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        total_rows, 6,
        "snapshots of pruned scans must be deleted too"
    );
    let oldest: i64 = s
        .conn
        .query_row("SELECT MIN(started_at) FROM scans", [], |r| r.get(0))
        .unwrap();
    assert_eq!(oldest, 3);
}

#[test]
fn retention_does_nothing_below_the_limit() {
    let mut s = Store::open_in_memory().unwrap();
    s.record_scan_keeping(1, &[ok("a", 0, None)], 10).unwrap();
    s.record_scan_keeping(2, &[ok("a", 0, None)], 10).unwrap();
    assert_eq!(s.scan_count().unwrap(), 2);
}

#[test]
fn data_persists_across_reopen_and_migration_is_idempotent() {
    let t = TempDir::new();
    let db = t.path().join("ares.db");
    {
        let mut s = Store::open(&db).unwrap();
        s.record_scan(42, &[ok("kept", 0, None)]).unwrap();
    }
    let s = Store::open(&db).unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(s.latest_scan().unwrap().unwrap().started_at, 42);
    assert_eq!(s.scan_count().unwrap(), 1);
}

#[test]
fn a_newer_schema_is_refused_and_left_untouched() {
    let t = TempDir::new();
    let db = t.path().join("future.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE marker(x); PRAGMA user_version = 99;")
            .unwrap();
    }
    match Store::open(&db) {
        Err(StoreError::NewerSchema { found, supported }) => {
            assert_eq!(found, 99);
            assert_eq!(supported, SCHEMA_VERSION);
        }
        Err(e) => panic!("wrong error: {e}"),
        Ok(_) => panic!("a newer database must be refused"),
    }
    let c = Connection::open(&db).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 99);
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'scans'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "no ares tables may be created in a newer database");
}

#[test]
fn database_and_directory_are_private() {
    let t = TempDir::new();
    let db = t.path().join("nested/data/ares.db");
    Store::open(&db).unwrap();
    let file_mode = fs::metadata(&db).unwrap().permissions().mode() & 0o777;
    let dir_mode = fs::metadata(db.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
}

#[test]
fn unusable_location_is_an_io_error() {
    let t = TempDir::new();
    let blocker = t.path().join("file");
    fs::write(&blocker, "x").unwrap();
    // The parent "directory" is actually a file.
    match Store::open(&blocker.join("ares.db")) {
        Err(StoreError::Io(_)) => {}
        Err(e) => panic!("expected an io error, got {e}"),
        Ok(_) => panic!("opening under a file must fail"),
    }
}

#[test]
fn foreign_keys_are_enforced() {
    let s = Store::open_in_memory().unwrap();
    let r = s.conn.execute(
        "INSERT INTO repo_snapshots (scan_id, path, name) VALUES (999, '/x', 'x')",
        [],
    );
    assert!(r.is_err(), "orphan snapshot rows must be rejected");
}

#[test]
fn recent_scans_are_newest_first_and_limited() {
    let mut s = Store::open_in_memory().unwrap();
    for i in 1..=4u64 {
        s.record_scan(i * 10, &[ok("a", 0, None)]).unwrap();
    }
    let two = s.recent_scans(2).unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!((two[0].id, two[1].id), (4, 3));
    assert_eq!(two[0].started_at, 40);
    assert_eq!(s.recent_scans(10).unwrap().len(), 4);
    assert!(Store::open_in_memory()
        .unwrap()
        .recent_scans(5)
        .unwrap()
        .is_empty());
}

#[test]
fn scan_reports_rebuild_exactly_what_was_recorded() {
    let mut s = Store::open_in_memory().unwrap();
    let mut detached = state(0, None);
    detached.detached = true;
    detached.branch = None;
    let mut unborn = state(0, None);
    unborn.unborn = true;
    unborn.conflicted = 2;
    let input = vec![
        ok("alpha", 5, Some(3)),
        RepoReport::new(&Path::new("/r").join("detached"), Ok(detached)),
        RepoReport::new(&Path::new("/r").join("fresh"), Ok(unborn)),
        broken("zeta"),
    ];
    let rec = s.record_scan(1, &input).unwrap();
    let back = s.scan_reports(rec.id).unwrap();
    assert_eq!(
        back, input,
        "read-back must equal what was written (paths sort the same)"
    );
}

#[test]
fn scan_reports_are_scoped_to_one_scan() {
    let mut s = Store::open_in_memory().unwrap();
    let first = s.record_scan(1, &[ok("a", 1, None)]).unwrap();
    let second = s
        .record_scan(2, &[ok("a", 9, None), ok("b", 0, None)])
        .unwrap();
    assert_eq!(s.scan_reports(first.id).unwrap().len(), 1);
    assert_eq!(s.scan_reports(second.id).unwrap().len(), 2);
    assert!(s.scan_reports(999).unwrap().is_empty());
}

#[test]
fn open_existing_does_not_create_anything() {
    let t = TempDir::new();
    let db = t.path().join("nested/ares.db");
    assert!(Store::open_existing(&db).unwrap().is_none());
    assert!(!db.exists());
    assert!(!db.parent().unwrap().exists());

    Store::open(&db).unwrap();
    assert!(Store::open_existing(&db).unwrap().is_some());
}

#[test]
fn open_existing_is_read_only_and_preserves_permissions_and_bytes() {
    let t = TempDir::new();
    let dir = t.path().join("ares");
    let db = dir.join("ares.db");
    {
        let mut s = Store::open(&db).unwrap();
        s.record_scan(100, &[ok("a", 1, None)]).unwrap();
    }
    let before_bytes = fs::read(&db).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();

    let s = Store::open_existing(&db).unwrap().unwrap();
    assert_eq!(s.latest_scan().unwrap().unwrap().started_at, 100);
    // Attempting a write must fail because the handle is SQLITE_OPEN_READ_ONLY.
    assert!(s.conn.execute("DELETE FROM scans", []).is_err());
    drop(s);

    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        fs::metadata(&db).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(fs::read(&db).unwrap(), before_bytes);
}

#[test]
fn open_existing_upgrades_v1_database_without_creating_new_files() {
    let t = TempDir::new();
    let db = t.path().join("v1.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch("PRAGMA user_version = 1;").unwrap();
        c.execute(
            "INSERT INTO scans (started_at, repo_count) VALUES (77, 1)",
            [],
        )
        .unwrap();
    }
    let s = Store::open_existing(&db).unwrap().unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(s.latest_scan().unwrap().unwrap().started_at, 77);
}

#[test]
fn v1_database_upgrades_to_v2_preserving_existing_scans() {
    let t = TempDir::new();
    let db = t.path().join("v1.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch("PRAGMA user_version = 1;").unwrap();
        c.execute(
            "INSERT INTO scans (started_at, repo_count) VALUES (77, 1)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO repo_snapshots (scan_id, path, name) VALUES (1, '/r/kept', 'kept')",
            [],
        )
        .unwrap();
    }

    let s = Store::open(&db).unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(s.latest_scan().unwrap().unwrap().started_at, 77);
    assert_eq!(s.scan_reports(1).unwrap().len(), 1);
}

#[test]
fn fts5_triggers_stay_in_sync_across_insert_update_and_cascade_delete() {
    let s = Store::open_in_memory().unwrap();
    s.conn
        .execute(
            "INSERT INTO file_scans (started_at, root_count, file_count) VALUES (1, 1, 1)",
            [],
        )
        .unwrap();
    s.conn
        .execute(
            "INSERT INTO indexed_files (root, rel_path, size, mtime_ns, ext, hash, sensitive, last_scan)
             VALUES ('/r', 'README.md', 20, 100, 'md', NULL, 0, 1)",
            [],
        )
        .unwrap();
    let fid = s.conn.last_insert_rowid();
    s.conn
        .execute(
            "INSERT INTO file_excerpts (file_id, content) VALUES (?1, 'initial alpha token')",
            [fid],
        )
        .unwrap();

    let count_match = |term: &str| -> i64 {
        s.conn
            .query_row(
                "SELECT COUNT(*) FROM file_excerpts_fts WHERE file_excerpts_fts MATCH ?1",
                [term],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(count_match("alpha"), 1);

    s.conn
        .execute(
            "UPDATE file_excerpts SET content = 'updated beta token' WHERE file_id = ?1",
            [fid],
        )
        .unwrap();
    assert_eq!(count_match("alpha"), 0);
    assert_eq!(count_match("beta"), 1);

    s.conn
        .execute("DELETE FROM indexed_files WHERE id = ?1", [fid])
        .unwrap();
    assert_eq!(count_match("beta"), 0);
}

#[test]
fn open_and_open_existing_refuse_symlink_database_and_symlink_dir() {
    let t = TempDir::new();
    let victim = t.path().join("victim");
    fs::write(&victim, "keep-content").unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();

    let dir = t.path().join("ares");
    fs::create_dir_all(&dir).unwrap();
    let link = dir.join("ares.db");
    std::os::unix::fs::symlink(&victim, &link).unwrap();

    assert!(
        Store::open(&link).is_err(),
        "Store::open must refuse symlink db"
    );
    assert!(
        Store::open_existing(&link).is_err(),
        "Store::open_existing must refuse symlink db"
    );
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep-content");
    assert_eq!(
        fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
        0o644,
        "target permissions must not be changed via symlink"
    );

    let real_dir = t.path().join("real-dir");
    fs::create_dir_all(&real_dir).unwrap();
    let dir_link = t.path().join("link-dir");
    std::os::unix::fs::symlink(&real_dir, &dir_link).unwrap();
    assert!(
        Store::open(&dir_link.join("ares.db")).is_err(),
        "Store::open must refuse symlink parent directory"
    );
}

#[test]
fn open_tightens_preexisting_permissive_directory_to_0700() {
    let t = TempDir::new();
    let dir = t.path().join("ares");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

    let db = dir.join("ares.db");
    Store::open(&db).unwrap();

    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&db).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn negative_user_version_and_corrupt_bytes_are_rejected() {
    let t = TempDir::new();
    let bad_ver = t.path().join("neg.db");
    {
        let c = Connection::open(&bad_ver).unwrap();
        c.execute_batch("PRAGMA user_version = -1;").unwrap();
    }
    assert!(
        Store::open(&bad_ver).is_err(),
        "negative user_version must fail instead of wrapping to usize::MAX"
    );

    let garbage = t.path().join("garbage.db");
    fs::write(&garbage, b"not a sqlite file at all\x00\xff").unwrap();
    assert!(Store::open(&garbage).is_err());
}

#[test]
fn scans_since_and_snapshots_since_filter_window_and_preserve_empty_scans() {
    let mut s = Store::open_in_memory().unwrap();
    s.record_scan(100, &[ok("old", 1, None)]).unwrap();
    s.record_scan(500, &[]).unwrap();
    s.record_scan(900, &[ok("a", 2, Some(1)), broken("b")])
        .unwrap();

    let scans = s.scans_since(500).unwrap();
    assert_eq!(scans.len(), 2);
    assert_eq!(scans[0].started_at, 900);
    assert_eq!(scans[1].started_at, 500);

    let full = s.snapshots_since(500).unwrap();
    assert_eq!(full.len(), 2);
    assert_eq!(full[0].scan.started_at, 900);
    assert_eq!(full[0].reports.len(), 2);
    assert_eq!(full[1].scan.started_at, 500);
    assert!(full[1].reports.is_empty());

    assert!(s.scans_since(1000).unwrap().is_empty());
    assert!(s.snapshots_since(1000).unwrap().is_empty());
}

#[test]
fn open_read_only_does_not_create_or_migrate_v2_database() {
    let t = TempDir::new();
    let missing = t.path().join("missing.db");
    assert!(Store::open_read_only(&missing).unwrap().is_none());
    assert!(!missing.exists());

    let db = t.path().join("v2.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch(MIGRATIONS[1]).unwrap();
        c.execute_batch("PRAGMA user_version = 2;").unwrap();
    }
    let before = fs::read(&db).unwrap();
    let (s, ver) = Store::open_read_only(&db).unwrap().unwrap();
    assert_eq!(ver, 2);
    drop(s);
    let after = fs::read(&db).unwrap();
    assert_eq!(before, after, "open_read_only must not migrate v2 database");

    let c = Connection::open(&db).unwrap();
    let still_ver: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(still_ver, 2);

    let link = t.path().join("link.db");
    std::os::unix::fs::symlink(&db, &link).unwrap();
    assert!(Store::open_read_only(&link).is_err());
}

#[test]
fn notes_persist_across_scan_history_pruning() {
    let mut s = Store::open_in_memory().unwrap();
    let p = Path::new("/r/alpha");
    s.set_note(p, "keep this note", 100).unwrap();
    for i in 1..=5 {
        s.record_scan_keeping(100 + i, &[ok("alpha", 1, Some(1))], 2)
            .unwrap();
    }
    assert_eq!(s.scans_since(0).unwrap().len(), 2);
    assert_eq!(s.get_note(p).unwrap().as_deref(), Some("keep this note"));
}

#[test]
fn notes_upsert_replace_clear_and_match_canonical_path() {
    let t = TempDir::new();
    let real = t.path().join("real");
    let repo = real.join("proj");
    fs::create_dir_all(&repo).unwrap();
    let link = t.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let via_link = link.join("proj");

    let mut s = Store::open_in_memory().unwrap();
    assert_eq!(s.get_note(&repo).unwrap(), None);
    s.set_note(&via_link, "first note", 10).unwrap();
    assert_eq!(s.get_note(&repo).unwrap().as_deref(), Some("first note"));
    assert_eq!(
        s.get_note(&via_link).unwrap().as_deref(),
        Some("first note")
    );
    s.set_note(&repo, "updated note", 20).unwrap();
    assert_eq!(
        s.get_note(&via_link).unwrap().as_deref(),
        Some("updated note")
    );
    let all = s.load_notes().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        all.get(&canonical_repo_key(&repo))
            .map(|n| (n.text.as_str(), n.updated_at)),
        Some(("updated note", 20))
    );
    assert!(s.clear_note(&via_link).unwrap());
    assert!(!s.clear_note(&repo).unwrap());
    assert_eq!(s.get_note(&repo).unwrap(), None);
}

#[test]
fn v3_database_upgrades_to_v4_preserving_notes_and_open_read_only_stays_v3() {
    let t = TempDir::new();
    let db = t.path().join("v3.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch(MIGRATIONS[1]).unwrap();
        c.execute_batch(MIGRATIONS[2]).unwrap();
        c.execute_batch("PRAGMA user_version = 3;").unwrap();
        c.execute(
            "INSERT INTO repo_notes (path, note, updated_at) VALUES ('/r/webshop', 'kept', 42)",
            [],
        )
        .unwrap();
    }

    let before = fs::read(&db).unwrap();
    let (ro, ver) = Store::open_read_only(&db).unwrap().unwrap();
    assert_eq!(ver, 3);
    assert_eq!(
        ro.get_note(Path::new("/r/webshop")).unwrap().as_deref(),
        Some("kept")
    );
    drop(ro);
    assert_eq!(fs::read(&db).unwrap(), before);

    let mut s = Store::open(&db).unwrap();
    assert_eq!(s.schema_version().unwrap(), 5);
    assert_eq!(
        s.get_note(Path::new("/r/webshop")).unwrap().as_deref(),
        Some("kept")
    );
    s.apply_alert_updates(&[("/r/webshop".into(), "conflict", 100)], &[])
        .unwrap();
    for i in 1..=4 {
        s.record_scan_keeping(100 + i, &[ok("webshop", 1, Some(1))], 2)
            .unwrap();
    }
    assert_eq!(s.load_alert_state().unwrap().len(), 1);
}

#[test]
fn v4_database_upgrades_to_v5_preserving_notes_and_alerts_and_open_read_only_stays_v4() {
    let t = TempDir::new();
    let db = t.path().join("v4.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch(MIGRATIONS[1]).unwrap();
        c.execute_batch(MIGRATIONS[2]).unwrap();
        c.execute_batch(MIGRATIONS[3]).unwrap();
        c.execute_batch("PRAGMA user_version = 4;").unwrap();
        c.execute(
            "INSERT INTO repo_notes (path, note, updated_at) VALUES ('/r/webshop', 'kept', 42)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO alert_state (path, kind, first_seen, alerted_at) VALUES ('/r/webshop', 'conflict', 10, 20)",
            [],
        )
        .unwrap();
    }

    let before = fs::read(&db).unwrap();
    let (ro, ver) = Store::open_read_only(&db).unwrap().unwrap();
    assert_eq!(ver, 4);
    assert_eq!(
        ro.get_note(Path::new("/r/webshop")).unwrap().as_deref(),
        Some("kept")
    );
    drop(ro);
    assert_eq!(fs::read(&db).unwrap(), before);

    let mut s = Store::open(&db).unwrap();
    assert_eq!(s.schema_version().unwrap(), 5);
    assert_eq!(
        s.get_note(Path::new("/r/webshop")).unwrap().as_deref(),
        Some("kept")
    );
    assert_eq!(s.load_alert_state().unwrap().len(), 1);
    assert!(s.load_parked().unwrap().is_empty());

    assert!(s.park_repo(Path::new("/r/webshop"), 100).unwrap());
    assert!(!s.park_repo(Path::new("/r/webshop"), 101).unwrap());
    assert!(s.is_parked(Path::new("/r/webshop")).unwrap());

    for i in 1..=4 {
        s.record_scan_keeping(100 + i, &[ok("webshop", 1, Some(1))], 2)
            .unwrap();
    }
    assert!(s.is_parked(Path::new("/r/webshop")).unwrap());
    assert_eq!(s.load_parked().unwrap().len(), 1);

    assert!(s.unpark_repo(Path::new("/r/webshop")).unwrap());
    assert!(!s.unpark_repo(Path::new("/r/webshop")).unwrap());
    assert!(!s.is_parked(Path::new("/r/webshop")).unwrap());
}

#[cfg(unix)]
#[test]
fn parked_matches_canonical_path_across_symlinked_parent_dir() {
    let t = TempDir::new();
    let real_parent = t.path().join("real");
    let link_parent = t.path().join("link");
    let repo = real_parent.join("webshop");
    fs::create_dir_all(&repo).unwrap();
    std::os::unix::fs::symlink(&real_parent, &link_parent).unwrap();
    let via_link = link_parent.join("webshop");

    let db = t.path().join("ares.db");
    let mut s = Store::open(&db).unwrap();
    assert!(s.park_repo(&via_link, 50).unwrap());
    assert!(s.is_parked(&repo).unwrap());
    assert!(s.is_parked(&via_link).unwrap());
    assert!(s.unpark_repo(&repo).unwrap());
    assert!(!s.is_parked(&via_link).unwrap());
}
