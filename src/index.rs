//! Local file indexer, content allowlist, sensitivity filter, and duplicate
//! confirmation.
//!
//! Safety properties:
//! - Read-only toward user files and directories (writes only to ARES's DB).
//! - Never follows symlinks during directory traversal or file opens
//!   (`O_NOFOLLOW`).
//! - Secret-like files are never opened or read; only metadata is stored.
//! - Content excerpts are stored only for allowlisted documentation paths and
//!   capped at 64 KiB.
//! - Duplicate detection groups by size, pre-filters with 64-bit FNV-1a, and
//!   confirms byte-for-byte equality on disk before reporting.

use crate::store::{DuplicateCandidateGroup, FileUpsert, Store, StoreError};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Maximum content bytes stored per allowlisted file (64 KiB).
pub const MAX_EXCERPT_BYTES: usize = 64 * 1024;

/// How many file operations are grouped into one SQLite transaction.
const BATCH_SIZE: usize = 500;

/// How many hashes are committed per transaction during duplicate pre-hashing.
const HASH_BATCH_SIZE: usize = 64;

/// Longest file extension kept.
const MAX_EXT_LEN: usize = 32;

/// 64-bit FNV-1a offset basis and prime.
/// Non-cryptographic and deterministic across platforms and Rust versions;
/// used only as a pre-filter after size grouping, never as proof of equality.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

const WEIGHT_EXTENSIONS: &[&str] = &[
    "safetensors",
    "gguf",
    "ggml",
    "ckpt",
    "onnx",
    "pt",
    "pth",
    "weights",
    "tflite",
    "mlmodel",
];

const LARGE_WEIGHT_EXTENSIONS: &[&str] = &["bin", "h5", "hdf5", "pb"];
const LARGE_WEIGHT_MIN_BYTES: u64 = 1_048_576;

#[derive(Debug, Clone)]
pub struct IndexOptions {
    /// Directory names to skip during traversal. `.git` is always skipped.
    pub exclude_dirs: Vec<String>,
    /// Maximum file size eligible for content hashing.
    pub max_hash_bytes: u64,
    /// Maximum number of non-skipped files visited in one run.
    pub max_files: usize,
    /// Wall-clock budget for one run.
    pub timeout: Duration,
    /// Current Unix timestamp in seconds.
    pub now_secs: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IndexReport {
    pub roots_scanned: usize,
    pub files_visited: usize,
    pub files_updated: usize,
    pub files_unchanged: usize,
    pub sensitive_files: usize,
    pub excerpts_stored: usize,
    pub hashes_computed: usize,
    pub pruned: usize,
    pub truncated: bool,
    pub timed_out: bool,
    pub errors: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub size: u64,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub skipped_unreadable: usize,
}

/// True for files whose contents must never be read or stored.
pub fn is_sensitive(rel_path: &Path) -> bool {
    if rel_path.components().any(|c| match c {
        Component::Normal(s) => {
            let low = s.to_string_lossy().to_ascii_lowercase();
            low == ".ssh" || low == ".gnupg"
        }
        _ => false,
    }) {
        return true;
    }

    let name = match rel_path.file_name() {
        Some(n) => n.to_string_lossy().to_ascii_lowercase(),
        None => return false,
    };
    if name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name.starts_with("id_dsa")
        || name.starts_with("credentials")
        || matches!(
            name.as_str(),
            ".netrc"
                | "_netrc"
                | ".npmrc"
                | ".pypirc"
                | ".pgpass"
                | ".htpasswd"
                | ".git-credentials"
        )
    {
        return true;
    }

    let ext = ext_of(rel_path);
    matches!(
        ext.as_str(),
        "pem" | "key" | "kdbx" | "p12" | "pfx" | "jks" | "keystore" | "ppk"
    )
}

/// True for ML model weight files that should be skipped entirely.
pub fn is_model_weight(rel_path: &Path, size: u64) -> bool {
    let ext = ext_of(rel_path);
    if WEIGHT_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    size >= LARGE_WEIGHT_MIN_BYTES && LARGE_WEIGHT_EXTENSIONS.contains(&ext.as_str())
}

/// True when the file may have up to 64 KiB of text excerpt stored for search.
pub fn is_content_allowed(rel_path: &Path) -> bool {
    if is_sensitive(rel_path) {
        return false;
    }
    let name = rel_path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.starts_with("readme") {
        return true;
    }
    if ext_of(rel_path) == "md" {
        return true;
    }
    if let Some(parent) = rel_path.parent() {
        for comp in parent.components() {
            if let Component::Normal(s) = comp {
                let low = s.to_string_lossy().to_ascii_lowercase();
                if low == "docs" || low == "doc" {
                    return true;
                }
            }
        }
    }
    false
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|e| {
            e.to_string_lossy()
                .to_ascii_lowercase()
                .chars()
                .take(MAX_EXT_LEN)
                .collect()
        })
        .unwrap_or_default()
}

fn open_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

fn read_excerpt(path: &Path, buf: &mut [u8]) -> io::Result<Option<String>> {
    let mut file = open_nofollow(path)?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let slice = &buf[..total];
    if slice.is_empty() || slice.contains(&0) {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(slice).into_owned()))
}

/// Compute a 64-bit FNV-1a hash of `path` when it is a regular file of
/// `expected_size` within `max_bytes`.
pub(crate) fn fnv1a64_file(
    path: &Path,
    expected_size: u64,
    max_bytes: u64,
    buf: &mut [u8],
) -> io::Result<Option<u64>> {
    let mut file = open_nofollow(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != expected_size || meta.len() > max_bytes {
        return Ok(None);
    }
    let mut hash = FNV_OFFSET;
    let mut read_total = 0u64;
    loop {
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                read_total += n as u64;
                if read_total > max_bytes || read_total > expected_size {
                    return Ok(None);
                }
                for &b in &buf[..n] {
                    hash ^= u64::from(b);
                    hash = hash.wrapping_mul(FNV_PRIME);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    if read_total != expected_size {
        return Ok(None);
    }
    Ok(Some(hash))
}

fn mtime_ns_of(meta: &fs::Metadata) -> i64 {
    match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
        },
        Err(_) => 0,
    }
}

fn should_skip_dir(name: &str, excludes: &HashSet<&str>) -> bool {
    name == ".git" || excludes.contains(name)
}

/// Incrementally index regular files under `roots` into `store`.
pub fn index_roots(
    store: &mut Store,
    roots: &[PathBuf],
    opts: &IndexOptions,
) -> Result<IndexReport, StoreError> {
    let mut unique_roots: Vec<PathBuf> = Vec::new();
    for r in roots {
        if !unique_roots.contains(r) {
            unique_roots.push(r.clone());
        }
    }

    let excludes: HashSet<&str> = opts.exclude_dirs.iter().map(String::as_str).collect();
    let scan_id = store.start_file_scan(opts.now_secs, unique_roots.len())?;
    let deadline = Instant::now() + opts.timeout;
    let mut report = IndexReport::default();
    let mut buf = vec![0u8; MAX_EXCERPT_BYTES];

    for root in &unique_roots {
        if report.files_visited >= opts.max_files {
            report.truncated = true;
            break;
        }
        if Instant::now() >= deadline {
            report.timed_out = true;
            break;
        }

        let root_meta = match fs::symlink_metadata(root) {
            Ok(m) => m,
            Err(e) => {
                report.errors.push((root.clone(), e.to_string()));
                continue;
            }
        };
        if root_meta.file_type().is_symlink() {
            report
                .errors
                .push((root.clone(), "refusing to follow symlink root".to_string()));
            continue;
        }
        if !root_meta.is_dir() {
            report
                .errors
                .push((root.clone(), "root is not a directory".to_string()));
            continue;
        }

        report.roots_scanned += 1;
        let root_str = root.to_string_lossy().into_owned();
        let existing = store.load_root_files(&root_str)?;

        let mut stack: Vec<PathBuf> = vec![root.clone()];
        let mut seen_ids: Vec<i64> = Vec::new();
        let mut upserts: Vec<FileUpsert> = Vec::new();
        let mut root_complete = true;

        while let Some(dir) = stack.pop() {
            if Instant::now() >= deadline {
                report.timed_out = true;
                root_complete = false;
                break;
            }
            if report.files_visited >= opts.max_files {
                report.truncated = true;
                root_complete = false;
                break;
            }

            let rd = match fs::read_dir(&dir) {
                Ok(r) => r,
                Err(e) => {
                    report.errors.push((dir, e.to_string()));
                    continue;
                }
            };

            let mut entries = Vec::new();
            for item in rd {
                match item {
                    Ok(e) => entries.push(e),
                    Err(e) => report.errors.push((dir.clone(), e.to_string())),
                }
            }
            entries.sort_by_key(|e| e.file_name());

            let mut subdirs = Vec::new();
            for entry in entries {
                if Instant::now() >= deadline {
                    report.timed_out = true;
                    root_complete = false;
                    break;
                }
                if report.files_visited >= opts.max_files {
                    report.truncated = true;
                    root_complete = false;
                    break;
                }

                let ft = match entry.file_type() {
                    Ok(t) => t,
                    Err(e) => {
                        report.errors.push((entry.path(), e.to_string()));
                        continue;
                    }
                };
                if ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name();
                let name_lossy = name.to_string_lossy();
                if ft.is_dir() {
                    if !should_skip_dir(name_lossy.as_ref(), &excludes) {
                        subdirs.push(entry.path());
                    }
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }

                let full = entry.path();
                let rel = full.strip_prefix(root).unwrap_or(&full);
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        report.errors.push((full, e.to_string()));
                        continue;
                    }
                };
                let size_u64 = meta.len();
                if is_model_weight(rel, size_u64) {
                    continue;
                }

                report.files_visited += 1;
                let rel_str = rel.to_string_lossy().into_owned();
                let size = i64::try_from(size_u64).unwrap_or(i64::MAX);
                let mtime_ns = mtime_ns_of(&meta);
                let sensitive = is_sensitive(rel);
                if sensitive {
                    report.sensitive_files += 1;
                }

                if let Some(prev) = existing.get(&rel_str) {
                    if prev.size == size && prev.mtime_ns == mtime_ns && prev.sensitive == sensitive
                    {
                        report.files_unchanged += 1;
                        seen_ids.push(prev.id);
                    } else {
                        let excerpt = load_excerpt_if_allowed(
                            &full,
                            rel,
                            sensitive,
                            &mut buf,
                            &mut report.errors,
                        );
                        if excerpt.is_some() {
                            report.excerpts_stored += 1;
                        }
                        report.files_updated += 1;
                        upserts.push(FileUpsert {
                            rel_path: rel_str,
                            size,
                            mtime_ns,
                            ext: ext_of(rel),
                            sensitive,
                            excerpt,
                        });
                    }
                } else {
                    let excerpt = load_excerpt_if_allowed(
                        &full,
                        rel,
                        sensitive,
                        &mut buf,
                        &mut report.errors,
                    );
                    if excerpt.is_some() {
                        report.excerpts_stored += 1;
                    }
                    report.files_updated += 1;
                    upserts.push(FileUpsert {
                        rel_path: rel_str,
                        size,
                        mtime_ns,
                        ext: ext_of(rel),
                        sensitive,
                        excerpt,
                    });
                }

                if seen_ids.len() + upserts.len() >= BATCH_SIZE {
                    store.commit_index_batch(&root_str, scan_id, &seen_ids, &upserts)?;
                    seen_ids.clear();
                    upserts.clear();
                }
            }

            if !root_complete {
                break;
            }
            for sd in subdirs.into_iter().rev() {
                stack.push(sd);
            }
        }

        store.commit_index_batch(&root_str, scan_id, &seen_ids, &upserts)?;
        if root_complete {
            report.pruned += store.prune_missing_files(&root_str, scan_id)?;
        } else {
            break;
        }
    }

    if !report.truncated && !report.timed_out {
        let candidates = store.duplicate_size_candidates(opts.max_hash_bytes)?;
        let mut hashes: Vec<(i64, u64)> = Vec::new();
        for c in candidates {
            if Instant::now() >= deadline {
                report.timed_out = true;
                break;
            }
            let path = Path::new(&c.root).join(&c.rel_path);
            match fnv1a64_file(&path, c.size, opts.max_hash_bytes, &mut buf) {
                Ok(Some(h)) => {
                    hashes.push((c.id, h));
                    report.hashes_computed += 1;
                }
                Ok(None) => {}
                Err(e) => report.errors.push((path, e.to_string())),
            }
            if hashes.len() >= HASH_BATCH_SIZE {
                store.set_file_hashes(&hashes)?;
                hashes.clear();
            }
        }
        store.set_file_hashes(&hashes)?;
    }

    if !report.truncated && !report.timed_out {
        store.finish_file_scan(scan_id, opts.now_secs, report.files_visited)?;
    }

    Ok(report)
}

fn load_excerpt_if_allowed(
    full: &Path,
    rel: &Path,
    sensitive: bool,
    buf: &mut [u8],
    errors: &mut Vec<(PathBuf, String)>,
) -> Option<String> {
    if sensitive || !is_content_allowed(rel) {
        return None;
    }
    match read_excerpt(full, buf) {
        Ok(text) => text,
        Err(e) => {
            errors.push((full.to_path_buf(), e.to_string()));
            None
        }
    }
}

/// Confirm candidate duplicate groups by reading and comparing bytes on disk.
pub fn find_duplicates(store: &Store, min_size: u64) -> Result<DuplicateReport, StoreError> {
    let candidates = store.duplicate_hash_groups(min_size)?;
    let mut report = DuplicateReport::default();
    let mut buf_a = vec![0u8; MAX_EXCERPT_BYTES];
    let mut buf_b = vec![0u8; MAX_EXCERPT_BYTES];

    for group in candidates {
        confirm_group(group, &mut report, &mut buf_a, &mut buf_b);
    }
    Ok(report)
}

fn confirm_group(
    group: DuplicateCandidateGroup,
    report: &mut DuplicateReport,
    buf_a: &mut [u8],
    buf_b: &mut [u8],
) {
    let mut live: Vec<PathBuf> = Vec::new();
    for (root, rel) in group.paths {
        let p = Path::new(&root).join(&rel);
        match fs::symlink_metadata(&p) {
            Ok(m) if !m.file_type().is_symlink() && m.is_file() && m.len() == group.size => {
                live.push(p);
            }
            Ok(_) => {}
            Err(_) => report.skipped_unreadable += 1,
        }
    }
    if live.len() < 2 {
        return;
    }
    if group.size == 0 {
        report.groups.push(DuplicateGroup {
            size: 0,
            files: live,
        });
        return;
    }

    let mut subgroups: Vec<Vec<PathBuf>> = Vec::new();
    for p in live {
        let mut matched = false;
        for sg in &mut subgroups {
            match files_equal(&sg[0], &p, group.size, buf_a, buf_b) {
                Ok(true) => {
                    sg.push(p.clone());
                    matched = true;
                    break;
                }
                Ok(false) => {}
                Err(_) => {
                    report.skipped_unreadable += 1;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            subgroups.push(vec![p]);
        }
    }

    for sg in subgroups {
        if sg.len() >= 2 {
            report.groups.push(DuplicateGroup {
                size: group.size,
                files: sg,
            });
        }
    }
}

fn read_chunk_exact(file: &mut File, buf: &mut [u8], limit: usize) -> io::Result<usize> {
    let mut total = 0usize;
    while total < limit {
        match file.read(&mut buf[total..limit]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn files_equal(
    a: &Path,
    b: &Path,
    expected_size: u64,
    buf_a: &mut [u8],
    buf_b: &mut [u8],
) -> io::Result<bool> {
    let mut fa = open_nofollow(a)?;
    let mut fb = open_nofollow(b)?;
    let ma = fa.metadata()?;
    let mb = fb.metadata()?;
    if !ma.is_file() || !mb.is_file() || ma.len() != expected_size || mb.len() != expected_size {
        return Ok(false);
    }
    let mut remaining = expected_size;
    while remaining > 0 {
        let want = (remaining as usize).min(buf_a.len());
        let na = read_chunk_exact(&mut fa, buf_a, want)?;
        let nb = read_chunk_exact(&mut fb, buf_b, want)?;
        if na != nb || na == 0 || buf_a[..na] != buf_b[..nb] {
            return Ok(false);
        }
        remaining -= na as u64;
    }
    Ok(true)
}
