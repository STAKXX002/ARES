use crate::discovery::{discover, resolve_repo_by_name, unique_selector, Options, RepoMatchError};
use crate::tests::util::TempDir;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// Fake a repository by creating a `.git` directory. Discovery only checks
/// for the entry's existence, so no real git is needed here.
fn mk_repo(dir: &Path) {
    fs::create_dir_all(dir.join(".git")).unwrap();
}

fn rel(root: &Path, found: &[PathBuf]) -> Vec<String> {
    found
        .iter()
        .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn finds_repos_at_various_depths() {
    let t = TempDir::new();
    mk_repo(&t.path().join("a"));
    mk_repo(&t.path().join("work/b"));
    mk_repo(&t.path().join("work/deep/c"));
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["a", "work/b", "work/deep/c"]);
    assert!(d.errors.is_empty());
}

#[test]
fn root_itself_can_be_a_repo() {
    let t = TempDir::new();
    mk_repo(t.path());
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(d.repos, vec![t.path().to_path_buf()]);
}

#[test]
fn git_file_counts_as_repo() {
    let t = TempDir::new();
    let wt = t.path().join("worktree");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), "gitdir: /somewhere/else\n").unwrap();
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["worktree"]);
}

#[test]
fn does_not_descend_into_a_repo() {
    let t = TempDir::new();
    mk_repo(&t.path().join("outer"));
    mk_repo(&t.path().join("outer/vendor/inner"));
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["outer"]);
}

#[test]
fn excluded_directories_are_skipped() {
    let t = TempDir::new();
    mk_repo(&t.path().join("keep"));
    mk_repo(&t.path().join("node_modules/pkg"));
    mk_repo(&t.path().join("proj/target/debug/dep"));
    mk_repo(&t.path().join(".history/snap"));
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["keep"]);
}

#[test]
fn custom_excludes_replace_defaults() {
    let t = TempDir::new();
    mk_repo(&t.path().join("node_modules/pkg"));
    mk_repo(&t.path().join("skipme/x"));
    let opts = Options {
        exclude_dirs: vec!["skipme".to_string()],
        ..Options::default()
    };
    let d = discover(&[t.path().to_path_buf()], &opts);
    assert_eq!(rel(t.path(), &d.repos), vec!["node_modules/pkg"]);
}

#[test]
fn max_depth_limits_the_walk() {
    let t = TempDir::new();
    mk_repo(&t.path().join("one"));
    mk_repo(&t.path().join("x/two"));
    mk_repo(&t.path().join("x/y/three"));
    let opts = Options {
        max_depth: 2,
        ..Options::default()
    };
    let d = discover(&[t.path().to_path_buf()], &opts);
    assert_eq!(rel(t.path(), &d.repos), vec!["one", "x/two"]);
}

#[test]
fn symlinks_are_not_followed() {
    let outside = TempDir::new();
    mk_repo(&outside.path().join("secret"));
    let t = TempDir::new();
    symlink(outside.path(), t.path().join("link")).unwrap();
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert!(d.repos.is_empty());
}

#[test]
fn symlink_loop_terminates() {
    let t = TempDir::new();
    fs::create_dir_all(t.path().join("a")).unwrap();
    symlink(t.path(), t.path().join("a/loop")).unwrap();
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert!(d.repos.is_empty());
}

#[test]
fn overlapping_roots_are_deduplicated() {
    let t = TempDir::new();
    mk_repo(&t.path().join("work/proj"));
    let roots = vec![t.path().to_path_buf(), t.path().join("work")];
    let d = discover(&roots, &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["work/proj"]);
}

#[test]
fn missing_root_is_recorded_as_error_not_panic() {
    let t = TempDir::new();
    let gone = t.path().join("nope");
    let d = discover(std::slice::from_ref(&gone), &Options::default());
    assert!(d.repos.is_empty());
    assert_eq!(d.errors.len(), 1);
    assert_eq!(d.errors[0].0, gone);
}

#[test]
fn results_are_sorted() {
    let t = TempDir::new();
    for n in ["zeta", "alpha", "mid"] {
        mk_repo(&t.path().join(n));
    }
    let d = discover(&[t.path().to_path_buf()], &Options::default());
    assert_eq!(rel(t.path(), &d.repos), vec!["alpha", "mid", "zeta"]);
}

#[test]
fn symlink_root_is_not_followed() {
    let t = TempDir::new();
    mk_repo(&t.path().join("real/proj"));
    let link = t.path().join("link-root");
    std::os::unix::fs::symlink(t.path().join("real"), &link).unwrap();

    let d = discover(std::slice::from_ref(&link), &Options::default());
    assert!(
        d.repos.is_empty(),
        "symlink root must not be followed: {:?}",
        d.repos
    );
    assert_eq!(d.errors.len(), 1);
    assert_eq!(d.errors[0].0, link);
}

#[test]
fn resolve_repo_matches_exact_case_insensitive_and_unique_prefix() {
    let cwd = Path::new("/other");
    let repos = vec![
        PathBuf::from("/code/webshop"),
        PathBuf::from("/code/webshop-admin"),
        PathBuf::from("/code/chess-bot"),
        PathBuf::from("/code/Weather-CLI"),
    ];
    // Exact match beats longer prefix.
    assert_eq!(
        resolve_repo_by_name("WEBSHOP", &repos, cwd),
        Ok(PathBuf::from("/code/webshop"))
    );
    // Unique prefix matches ignoring case.
    assert_eq!(
        resolve_repo_by_name("chess", &repos, cwd),
        Ok(PathBuf::from("/code/chess-bot"))
    );
    assert_eq!(
        resolve_repo_by_name("weather", &repos, cwd),
        Ok(PathBuf::from("/code/Weather-CLI"))
    );
}

#[test]
fn resolve_repo_reports_ambiguous_prefix_and_duplicate_exact_names() {
    let cwd = Path::new("/other");
    let repos = vec![
        PathBuf::from("/a/webshop"),
        PathBuf::from("/b/webshop"),
        PathBuf::from("/code/blog-api"),
        PathBuf::from("/code/blog-engine"),
    ];
    assert_eq!(
        resolve_repo_by_name("webshop", &repos, cwd),
        Err(RepoMatchError::Ambiguous(vec![
            PathBuf::from("/a/webshop"),
            PathBuf::from("/b/webshop"),
        ]))
    );
    assert_eq!(
        resolve_repo_by_name("blog", &repos, cwd),
        Err(RepoMatchError::Ambiguous(vec![
            PathBuf::from("/code/blog-api"),
            PathBuf::from("/code/blog-engine"),
        ]))
    );
}

#[test]
fn resolve_repo_suggests_close_names_on_no_match() {
    let cwd = Path::new("/other");
    let repos = vec![
        PathBuf::from("/code/webshop"),
        PathBuf::from("/code/blog-engine"),
        PathBuf::from("/code/chess-bot"),
        PathBuf::from("/code/weather-cli"),
    ];
    match resolve_repo_by_name("webshpo", &repos, cwd) {
        Err(RepoMatchError::NotFound { suggestions }) => {
            assert_eq!(suggestions.first().map(String::as_str), Some("webshop"));
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
    match resolve_repo_by_name("engine", &repos, cwd) {
        Err(RepoMatchError::NotFound { suggestions }) => {
            assert!(
                suggestions.contains(&"blog-engine".to_string()),
                "{suggestions:?}"
            );
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
    match resolve_repo_by_name("zzzzzzzz", &repos, cwd) {
        Err(RepoMatchError::NotFound { suggestions }) => {
            assert!(suggestions.is_empty(), "{suggestions:?}");
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn resolve_repo_matches_full_and_trailing_paths_including_top_level() {
    let t = TempDir::new();
    let root = t.path().join("code");
    let top = root.join("webshop");
    let nested = root.join("archive/webshop");
    mk_repo(&top);
    mk_repo(&nested);
    let repos = vec![nested.clone(), top.clone()];

    // Case-insensitive trailing path.
    assert_eq!(
        resolve_repo_by_name("ARCHIVE/WEBSHOP", &repos, t.path()),
        Ok(nested.clone())
    );
    // Top-level repo selected via parent/name.
    assert_eq!(
        resolve_repo_by_name("code/webshop", &repos, t.path()),
        Ok(top.clone())
    );
    // Absolute path with trailing slash.
    assert_eq!(
        resolve_repo_by_name(&format!("{}/", nested.display()), &repos, t.path()),
        Ok(nested.clone())
    );
    // Relative path resolved against cwd.
    assert_eq!(resolve_repo_by_name("./webshop", &repos, &root), Ok(top));
}

#[test]
fn unique_selector_respects_cwd_and_selects_top_level_repo() {
    let t = TempDir::new();
    let roots_code = t.path().join("roots/code");
    let top = roots_code.join("webshop");
    let nested = roots_code.join("archive/webshop");
    mk_repo(&top);
    mk_repo(&nested);

    // Also place a colliding relative path `code/webshop` under cwd pointing to `nested` via symlink.
    let cwd = t.path().join("work");
    fs::create_dir_all(cwd.join("code")).unwrap();
    symlink(&nested, cwd.join("code/webshop")).unwrap();

    let repos = vec![nested.clone(), top.clone()];
    let sel_top = unique_selector(&top, &repos, &cwd);
    assert_ne!(
        sel_top, "code/webshop",
        "must avoid relative path collision in cwd"
    );
    assert_eq!(resolve_repo_by_name(&sel_top, &repos, &cwd), Ok(top));

    let sel_nested = unique_selector(&nested, &repos, &cwd);
    assert_eq!(resolve_repo_by_name(&sel_nested, &repos, &cwd), Ok(nested));
}
