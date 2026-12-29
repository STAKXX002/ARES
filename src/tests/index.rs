use crate::app::{run, Env};
use crate::config::{DEFAULT_INDEX_EXCLUDES, DEFAULT_INDEX_MAX_HASH_BYTES};
use crate::discovery::DEFAULT_EXCLUDES;
use crate::index::{find_duplicates, index_roots, IndexOptions, MAX_EXCERPT_BYTES};
use crate::render;
use crate::store::Store;
use crate::tests::util::TempDir;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn default_opts() -> IndexOptions {
    let mut excludes: Vec<String> = DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).collect();
    excludes.extend(DEFAULT_INDEX_EXCLUDES.iter().map(|s| s.to_string()));
    IndexOptions {
        exclude_dirs: excludes,
        max_hash_bytes: DEFAULT_INDEX_MAX_HASH_BYTES,
        max_files: 100_000,
        timeout: Duration::from_secs(60),
        now_secs: 1_700_000_000,
    }
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u32)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let ft = entry.file_type().unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                let bytes = fs::read(&path).unwrap();
                let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                out.insert(rel, (bytes, mode));
            }
        }
    }
    out
}

fn test_env(t: &TempDir) -> Env {
    Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_000,
        gh_program: PathBuf::from("/nonexistent/gh"),
        notify_program: PathBuf::from("/nonexistent/notify-send"),
        curl_program: PathBuf::from("/nonexistent/curl"),
        secret_tool_program: PathBuf::from("/nonexistent/secret-tool"),
        groq_api_key: None,
        stdin_is_tty: false,
        stdout_is_tty: false,
        stderr_is_tty: false,
        no_color: false,
        term_is_dumb: false,
        utf8_locale: false,
    }
}

fn run_cli(env: &Env, args: &[&str]) -> (i32, String, String) {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&owned, env, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn indexing_leaves_user_tree_byte_for_byte_unchanged() {
    let t = TempDir::new();
    let root = t.path().join("tree");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    fs::write(root.join("README.md"), "# ARES\nsearch token here\n").unwrap();
    fs::write(root.join("docs/arch.txt"), "architecture overview\n").unwrap();
    fs::write(root.join("a.bin"), b"identical-content").unwrap();
    fs::write(root.join("b.bin"), b"identical-content").unwrap();
    fs::write(root.join(".git/objects/obj"), b"git-data").unwrap();
    fs::write(root.join(".env"), "API_KEY=secret\n").unwrap();

    let before = snapshot_tree(&root);
    let mut store = Store::open_in_memory().unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    let after = snapshot_tree(&root);

    assert_eq!(before, after);
    assert_eq!(rep.files_visited, 5);
    assert_eq!(rep.sensitive_files, 1);
    assert_eq!(rep.excerpts_stored, 2);
}

#[test]
fn skips_git_excludes_and_model_weights() {
    let t = TempDir::new();
    let root = t.path().join("proj");
    for dir in [
        ".git",
        "node_modules/pkg",
        "target/debug",
        ".venv/lib",
        "__pycache__",
        "checkpoints",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("ignored.txt"), "skip me").unwrap();
    }
    fs::write(root.join("model.safetensors"), b"weights").unwrap();
    fs::write(root.join("llama.gguf"), b"weights").unwrap();
    fs::write(root.join("net.onnx"), b"weights").unwrap();
    fs::write(root.join("big.bin"), vec![1u8; 1_048_576]).unwrap();
    fs::write(root.join("small.bin"), b"keep small bin").unwrap();
    fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();

    let mut opts = default_opts();
    opts.exclude_dirs.push("checkpoints".to_string());
    let mut store = Store::open_in_memory().unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &opts).unwrap();

    assert_eq!(rep.files_visited, 2);
    assert_eq!(store.search_files("small", None, 10).unwrap().len(), 1);
    assert_eq!(store.search_files("main", Some("rs"), 10).unwrap().len(), 1);
    assert!(store
        .search_files("safetensors", None, 10)
        .unwrap()
        .is_empty());
    assert!(store.search_files("big", None, 10).unwrap().is_empty());
    assert!(store.search_files("ignored", None, 10).unwrap().is_empty());
}

#[test]
fn symlink_loops_and_file_symlinks_are_never_followed() {
    let t = TempDir::new();
    let outside = TempDir::new();
    fs::write(outside.path().join("secret.md"), "outside secret").unwrap();

    let root = t.path().join("root");
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/real.md"), "inside real").unwrap();
    symlink(&root, root.join("a/b/loop")).unwrap();
    symlink(outside.path(), root.join("a/out_dir")).unwrap();
    symlink(outside.path().join("secret.md"), root.join("a/link.md")).unwrap();

    let mut store = Store::open_in_memory().unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(rep.files_visited, 1);
    assert!(rep.errors.is_empty());
    assert!(store.search_files("outside", None, 10).unwrap().is_empty());
    assert_eq!(store.search_files("inside", None, 10).unwrap().len(), 1);

    // Passing a symlink directly as root is refused without traversal.
    let link_root = t.path().join("link_root");
    symlink(outside.path(), &link_root).unwrap();
    let rep2 = index_roots(
        &mut store,
        std::slice::from_ref(&link_root),
        &default_opts(),
    )
    .unwrap();
    assert_eq!(rep2.roots_scanned, 0);
    assert_eq!(rep2.errors.len(), 1);
}

#[test]
fn secret_files_are_never_read_and_stay_out_of_search_and_duplicates() {
    let t = TempDir::new();
    let root = t.path().join("secrets");
    fs::create_dir_all(root.join(".ssh")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();

    // Mode 0000: any attempt to open/read this file fails with EACCES for non-root.
    let unreadable_env = root.join(".env");
    fs::write(&unreadable_env, "TOP_SECRET_NEVER_READ=1").unwrap();
    fs::set_permissions(&unreadable_env, fs::Permissions::from_mode(0o000)).unwrap();

    let unreadable_key = root.join("deploy.key");
    fs::write(&unreadable_key, "PRIVATE KEY DATA").unwrap();
    fs::set_permissions(&unreadable_key, fs::Permissions::from_mode(0o000)).unwrap();

    // Readable secret files with identical content: must still never be read,
    // indexed for content, or surfaced in search/duplicates.
    fs::write(root.join(".env.local"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join("credentials.json"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join("id_rsa"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join("cert.pem"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join(".netrc"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join("vault.kdbx"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join(".ssh/config"), "SECRET_TOKEN_MARKER_123").unwrap();
    // Even under docs/, a .pem/.env must stay sensitive and unread.
    fs::write(root.join("docs/.env.prod"), "SECRET_TOKEN_MARKER_123").unwrap();
    fs::write(root.join("README.md"), "public documentation only").unwrap();

    let db = t.path().join("ares.db");
    let mut store = Store::open(&db).unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();

    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(rep.sensitive_files, 10);
    assert_eq!(rep.excerpts_stored, 1);

    assert!(store
        .search_files("SECRET_TOKEN_MARKER_123", None, 20)
        .unwrap()
        .is_empty());
    assert!(store.search_files(".env", None, 20).unwrap().is_empty());
    assert!(store
        .search_files("credentials", None, 20)
        .unwrap()
        .is_empty());
    assert!(find_duplicates(&store, 0).unwrap().groups.is_empty());

    let conn = Connection::open(&db).unwrap();
    let excerpt_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM file_excerpts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(excerpt_count, 1);
    let sensitive_hashed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM indexed_files WHERE sensitive = 1 AND hash IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sensitive_hashed, 0);

    // Restore permissions so cleanup is clean on every environment.
    let _ = fs::set_permissions(&unreadable_env, fs::Permissions::from_mode(0o600));
    let _ = fs::set_permissions(&unreadable_key, fs::Permissions::from_mode(0o600));
}

#[test]
fn content_allowlist_and_64kib_cap() {
    let t = TempDir::new();
    let root = t.path().join("docs_proj");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();

    let mut big_md = "a".repeat(MAX_EXCERPT_BYTES - 10);
    big_md.push_str(" headtoken ");
    big_md.push_str("tailtoken_beyond_64k");
    fs::write(root.join("README.md"), &big_md).unwrap();
    fs::write(root.join("docs/guide.txt"), "guide_inside_docs").unwrap();
    fs::write(
        root.join("docs/image.png"),
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "code_not_in_allowlist").unwrap();

    let db = t.path().join("ares.db");
    let mut store = Store::open(&db).unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(rep.excerpts_stored, 2);

    assert_eq!(store.search_files("headtoken", None, 10).unwrap().len(), 1);
    assert!(store
        .search_files("tailtoken_beyond_64k", None, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .search_files("guide_inside_docs", None, 10)
            .unwrap()
            .len(),
        1
    );
    assert!(store
        .search_files("code_not_in_allowlist", None, 10)
        .unwrap()
        .is_empty());
    assert_eq!(store.search_files("lib", Some("rs"), 10).unwrap().len(), 1);

    let conn = Connection::open(&db).unwrap();
    let len: i64 = conn
        .query_row(
            "SELECT LENGTH(CAST(content AS BLOB)) FROM file_excerpts e
             JOIN indexed_files f ON f.id = e.file_id
             WHERE f.rel_path = 'README.md'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(len as usize, MAX_EXCERPT_BYTES);
}

#[test]
fn incremental_reindex_and_deleted_files() {
    let t = TempDir::new();
    let root = t.path().join("inc");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("README.md"), "alpha_term").unwrap();
    fs::write(root.join("notes.md"), "beta_term").unwrap();
    fs::write(root.join("code.rs"), "fn f() {}").unwrap();

    let mut store = Store::open_in_memory().unwrap();
    let r1 = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(r1.files_updated, 3);
    assert_eq!(r1.files_unchanged, 0);

    let r2 = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(r2.files_updated, 0);
    assert_eq!(r2.files_unchanged, 3);

    // Modify one file (length change guarantees mtime/size difference even on coarse clocks).
    fs::write(root.join("notes.md"), "gamma_term_longer").unwrap();
    let r3 = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(r3.files_updated, 1);
    assert_eq!(r3.files_unchanged, 2);
    assert!(store
        .search_files("beta_term", None, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .search_files("gamma_term_longer", None, 10)
            .unwrap()
            .len(),
        1
    );

    // Delete notes.md and run a complete re-index: pruned from index and FTS5.
    fs::remove_file(root.join("notes.md")).unwrap();
    let r4 = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert_eq!(r4.pruned, 1);
    assert_eq!(r4.files_visited, 2);
    assert!(store
        .search_files("gamma_term_longer", None, 10)
        .unwrap()
        .is_empty());
}

#[test]
fn interrupted_run_commits_batches_preserves_unvisited_and_resumes() {
    let t = TempDir::new();
    let root = t.path().join("batch");
    fs::create_dir_all(&root).unwrap();
    for i in 0..6 {
        fs::write(root.join(format!("doc_{i}.md")), format!("token_{i}")).unwrap();
    }

    let db = t.path().join("ares.db");
    let mut store = Store::open(&db).unwrap();
    let mut opts = default_opts();
    opts.max_files = 3;

    let r1 = index_roots(&mut store, std::slice::from_ref(&root), &opts).unwrap();
    assert!(r1.truncated);
    assert_eq!(r1.files_visited, 3);
    assert_eq!(r1.files_updated, 3);

    // Resume with a full budget: first 3 are unchanged, remaining 3 get indexed.
    opts.max_files = 100;
    let r2 = index_roots(&mut store, std::slice::from_ref(&root), &opts).unwrap();
    assert!(!r2.truncated);
    assert_eq!(r2.files_visited, 6);
    assert_eq!(r2.files_unchanged, 3);
    assert_eq!(r2.files_updated, 3);

    // Another truncated run on the full tree must NOT prune the unvisited files.
    opts.max_files = 2;
    let r3 = index_roots(&mut store, std::slice::from_ref(&root), &opts).unwrap();
    assert!(r3.truncated);
    assert_eq!(r3.pruned, 0);

    let conn = Connection::open(&db).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM indexed_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 6);
}

#[test]
fn duplicates_confirm_bytes_and_reject_same_hash_collisions() {
    let t = TempDir::new();
    let root = t.path().join("dups");
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("dup_1.txt"), b"exact-duplicate-bytes").unwrap();
    fs::write(root.join("dup_2.txt"), b"exact-duplicate-bytes").unwrap();
    fs::write(root.join("collide_a.txt"), b"AAAA-1111-diff").unwrap();
    fs::write(root.join("collide_b.txt"), b"BBBB-2222-diff").unwrap();
    fs::write(root.join("empty_a.txt"), b"").unwrap();
    fs::write(root.join("empty_b.txt"), b"").unwrap();
    // Larger than max_hash_bytes below: must not be hashed or reported.
    fs::write(root.join("big_a.dat"), vec![7u8; 200]).unwrap();
    fs::write(root.join("big_b.dat"), vec![7u8; 200]).unwrap();

    let db = t.path().join("ares.db");
    let mut store = Store::open(&db).unwrap();
    let mut opts = default_opts();
    opts.max_hash_bytes = 100;
    index_roots(&mut store, std::slice::from_ref(&root), &opts).unwrap();

    // Force an artificial 64-bit hash collision on collide_a and collide_b.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE indexed_files SET hash = 123456789 WHERE rel_path IN ('collide_a.txt', 'collide_b.txt')",
            [],
        )
        .unwrap();
    }

    let report = find_duplicates(&store, 1).unwrap();
    assert_eq!(report.groups.len(), 1, "{:?}", report.groups);
    assert_eq!(report.groups[0].size, 21);
    assert_eq!(
        report.groups[0].files,
        vec![root.join("dup_1.txt"), root.join("dup_2.txt")]
    );

    // With min_size = 0, empty files appear too, while collision files still do not.
    let with_empty = find_duplicates(&store, 0).unwrap();
    assert_eq!(with_empty.groups.len(), 2);
}

#[test]
fn hostile_filenames_and_fts_special_queries_are_safe() {
    let t = TempDir::new();
    let root = t.path().join("hostile");
    fs::create_dir_all(&root).unwrap();

    let evil_name = "bad\x1b[31m\nname.md";
    fs::write(
        root.join(evil_name),
        "hello\x1b[2J\nworld foo-bar \"quoted\" content",
    )
    .unwrap();
    fs::write(root.join("copy\x1b[31m.txt"), "same-bytes-123").unwrap();
    fs::write(root.join("copy\n2.txt"), "same-bytes-123").unwrap();

    let mut store = Store::open_in_memory().unwrap();
    let rep = index_roots(&mut store, std::slice::from_ref(&root), &default_opts()).unwrap();
    assert!(!render::index(&rep).contains('\x1b'));

    for q in ["foo-bar", "\"quoted\"", "---", "hello OR world", "()"] {
        let hits = store.search_files(q, None, 10).unwrap();
        let rendered = render::file_search(q, &hits);
        assert!(!rendered.contains('\x1b'), "{rendered:?}");
    }

    let hits = store.search_files("foo-bar", None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    let out = render::file_search("foo-bar", &hits);
    assert!(!out.contains('\x1b'));
    assert!(out.contains("bad?[31m?name.md"));

    let dups = find_duplicates(&store, 1).unwrap();
    assert_eq!(dups.groups.len(), 1);
    let dup_out = render::file_duplicates(&dups);
    assert!(!dup_out.contains('\x1b'));
    assert!(dup_out.contains("copy?[31m.txt"));
    assert!(dup_out.contains("copy?2.txt"));
}

#[test]
fn search_and_duplicates_are_read_only_and_never_create_db() {
    let t = TempDir::new();
    let env = test_env(&t);

    // Before indexing: neither search nor duplicates creates the database.
    let (c, out, err) = run_cli(&env, &["files", "search", "anything"]);
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("No file index yet"));
    assert!(!t.path().join("data").exists());

    let (c, out, err) = run_cli(&env, &["files", "duplicates"]);
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("No file index yet"));
    assert!(!t.path().join("data").exists());

    // Now index a directory with a duplicate pair and a README.
    let root = t.path().join("workspace");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("README.md"), "unique_search_phrase\n").unwrap();
    fs::write(root.join("x.txt"), b"dup-bytes").unwrap();
    fs::write(root.join("y.txt"), b"dup-bytes").unwrap();

    let (c, out, err) = run_cli(&env, &["index", "--root", root.to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("Indexed 3 files"), "{out}");

    let db_path = t.path().join("data/ares/ares.db");
    let before = fs::read(&db_path).unwrap();

    let (c, out, err) = run_cli(
        &env,
        &[
            "files",
            "search",
            "unique_search_phrase",
            "--ext",
            "md",
            "--limit",
            "5",
        ],
    );
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("README.md"), "{out}");

    let (c, out, err) = run_cli(&env, &["files", "duplicates", "--min-size", "1"]);
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("9 bytes (2 copies)"), "{out}");

    assert_eq!(fs::read(&db_path).unwrap(), before);
}
