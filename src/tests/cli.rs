use crate::cli::*;
use std::path::PathBuf;

fn args(s: &str) -> Vec<String> {
    s.split_whitespace().map(|t| t.to_string()).collect()
}

fn cmd(s: &str) -> Command {
    parse(&args(s)).unwrap().command
}

fn err(s: &str) -> String {
    parse(&args(s)).unwrap_err().0
}

#[test]
fn no_arguments_shows_today() {
    assert_eq!(cmd(""), Command::Today);
}

#[test]
fn help_and_version_flags() {
    assert_eq!(cmd("--help"), Command::Help);
    assert_eq!(cmd("-h"), Command::Help);
    assert_eq!(cmd("--version"), Command::Version);
    assert_eq!(cmd("-V"), Command::Version);
    assert_eq!(cmd("help"), Command::Help);
    assert_eq!(cmd("version"), Command::Version);
}

#[test]
fn help_flag_wins_after_a_command() {
    assert_eq!(cmd("repos --help"), Command::Help);
}

#[test]
fn repos_defaults() {
    assert_eq!(cmd("repos"), Command::Repos(ReposArgs::default()));
}

#[test]
fn repos_dirty_flag() {
    match cmd("repos --dirty") {
        Command::Repos(r) => assert!(r.dirty_only),
        other => panic!("{other:?}"),
    }
}

#[test]
fn repos_roots_from_flag_equals_form_and_positional() {
    match cmd("repos --root /a --root=/b /c --dirty") {
        Command::Repos(r) => {
            assert_eq!(
                r.roots,
                vec![
                    PathBuf::from("/a"),
                    PathBuf::from("/b"),
                    PathBuf::from("/c")
                ]
            );
            assert!(r.dirty_only);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn global_options_work_before_and_after_the_command() {
    let a = parse(&args("--voice cheerful repos --config /x.toml")).unwrap();
    assert_eq!(a.global.voice.as_deref(), Some("cheerful"));
    assert_eq!(a.global.config_path, Some(PathBuf::from("/x.toml")));
    assert!(matches!(a.command, Command::Repos(_)));
}

#[test]
fn equals_forms_for_global_options() {
    let a = parse(&args("--voice=deadpan --config=/y.toml config")).unwrap();
    assert_eq!(a.global.voice.as_deref(), Some("deadpan"));
    assert_eq!(a.global.config_path, Some(PathBuf::from("/y.toml")));
    assert_eq!(a.command, Command::Config);
}

#[test]
fn missing_option_values_are_errors() {
    assert!(err("repos --root").contains("--root needs a value"));
    assert!(err("--config").contains("--config needs a value"));
    assert!(err("--voice").contains("--voice needs a value"));
    assert!(err("--config=").contains("non-empty"));
    assert!(err("repos --root=").contains("non-empty"));
}

#[test]
fn unknown_command_lists_the_valid_ones() {
    let e = err("frobnicate");
    assert!(e.contains("unknown command 'frobnicate'"));
    for c in COMMANDS {
        assert!(e.contains(c), "{e}");
    }
}

#[test]
fn unknown_option_for_repos_is_an_error() {
    assert!(err("repos --delete").contains("unknown option '--delete'"));
    assert!(err("repos -x").contains("unknown option '-x'"));
}

#[test]
fn config_takes_no_arguments() {
    assert_eq!(cmd("config"), Command::Config);
    assert!(err("config extra").contains("no arguments"));
}

#[test]
fn flag_order_does_not_matter() {
    assert_eq!(cmd("repos --dirty /a"), cmd("repos /a --dirty"));
}

#[test]
fn help_text_mentions_every_command_and_voice() {
    let h = help_text();
    for c in COMMANDS {
        assert!(h.contains(c), "help is missing {c}");
    }
    assert!(h.contains("plain"));
    assert!(h.contains("cheerful"));
    assert!(h.contains("deadpan"));
    assert!(h.contains("never modifies your repositories"));
    assert!(h.contains("`scan`, `watch`, and `index`"));
}

#[test]
fn status_command_accepts_roots_but_not_dirty() {
    match cmd("status --root /a /b") {
        Command::Status(r) => {
            assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
            assert!(!r.dirty_only);
        }
        other => panic!("{other:?}"),
    }
    assert!(err("status --dirty").contains("unknown option '--dirty' for 'status'"));
}

#[test]
fn bare_status_has_no_roots() {
    assert_eq!(cmd("status"), Command::Status(ReposArgs::default()));
}

#[test]
fn scan_command_accepts_roots_but_not_dirty() {
    match cmd("scan /a --root /b") {
        Command::Scan(r) => assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]),
        other => panic!("{other:?}"),
    }
    assert!(err("scan --dirty").contains("unknown option '--dirty' for 'scan'"));
    assert_eq!(cmd("scan"), Command::Scan(ReposArgs::default()));
}

#[test]
fn changes_command_accepts_since_and_rejects_bad_args() {
    assert_eq!(cmd("changes"), Command::Changes(ChangesArgs::default()));
    assert_eq!(
        cmd("changes --since 7"),
        Command::Changes(ChangesArgs {
            since_days: Some(7)
        })
    );
    assert!(err("changes now").contains("unexpected argument 'now' for 'changes'"));
    assert!(err("changes --dirty").contains("unknown option '--dirty' for 'changes'"));
    assert!(err("changes --since 0").contains("--since must be a whole number"));
}

#[test]
fn history_command_parses_optional_name_and_days() {
    assert_eq!(
        cmd("history"),
        Command::History(HistoryArgs {
            name: None,
            days: 30,
        })
    );
    assert_eq!(
        cmd("history proj --days 14"),
        Command::History(HistoryArgs {
            name: Some("proj".into()),
            days: 14,
        })
    );
    assert!(err("history a b").contains("at most one repository name"));
    assert!(err("history --days 0").contains("--days must be a whole number"));
    assert!(err("history --bogus").contains("unknown option '--bogus'"));
}

#[test]
fn github_command_accepts_roots_but_not_dirty() {
    match cmd("github /a --root /b") {
        Command::Github(r) => assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]),
        other => panic!("{other:?}"),
    }
    assert!(err("github --dirty").contains("unknown option '--dirty' for 'github'"));
    assert_eq!(cmd("github"), Command::Github(ReposArgs::default()));
}

#[test]
fn online_is_accepted_only_by_github() {
    match cmd("github --online /a") {
        Command::Github(r) => {
            assert!(r.online);
            assert_eq!(r.roots, vec![PathBuf::from("/a")]);
        }
        other => panic!("{other:?}"),
    }
    match cmd("github") {
        Command::Github(r) => assert!(!r.online, "online must be opt-in"),
        other => panic!("{other:?}"),
    }
    for c in ["repos", "status", "scan"] {
        assert!(
            err(&format!("{c} --online")).contains("unknown option '--online'"),
            "{c}"
        );
    }
}

#[test]
fn help_describes_online_as_optional() {
    let h = help_text();
    assert!(h.contains("--online"));
    assert!(h.contains("Offline by default"));
}

#[test]
fn stale_command_takes_days_and_roots() {
    match cmd("stale --days 30 /a --root /b") {
        Command::Stale(r) => {
            assert_eq!(r.days, Some(30));
            assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
        }
        other => panic!("{other:?}"),
    }
    match cmd("stale --days=7") {
        Command::Stale(r) => assert_eq!(r.days, Some(7)),
        other => panic!("{other:?}"),
    }
    match cmd("stale") {
        Command::Stale(r) => assert_eq!(r.days, None, "the config decides when --days is absent"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn stale_days_must_be_a_sensible_whole_number() {
    for bad in ["0", "3651", "-5", "abc", "1.5", "", "99999999999999999999"] {
        let e = parse(&["stale".to_string(), format!("--days={bad}")])
            .unwrap_err()
            .0;
        assert!(
            e.contains("--days must be a whole number from 1 to 3650"),
            "{bad:?}: {e}"
        );
    }
    assert!(err("stale --days").contains("--days needs a value"));
    assert!(parse(&["stale".to_string(), "--days=1".to_string()]).is_ok());
    assert!(parse(&["stale".to_string(), "--days=3650".to_string()]).is_ok());
}

#[test]
fn days_is_only_accepted_by_stale() {
    for c in ["repos", "status", "scan", "github"] {
        assert!(
            err(&format!("{c} --days 5")).contains("unknown option '--days'"),
            "{c}"
        );
    }
}

#[test]
fn ask_with_no_arguments_asks_the_default_question() {
    assert_eq!(cmd("ask"), Command::Ask(AskArgs::default()));
}

#[test]
fn ask_takes_one_question_and_its_flags() {
    let args = vec![
        "ask".to_string(),
        "which repos are neglected?".to_string(),
        "--dry-run".to_string(),
        "--online".to_string(),
        "--alias".to_string(),
        "--root".to_string(),
        "/a".to_string(),
        "--root=/b".to_string(),
    ];
    match parse(&args).unwrap().command {
        Command::Ask(a) => {
            assert_eq!(a.question.as_deref(), Some("which repos are neglected?"));
            assert!(a.dry_run && a.online && a.alias);
            assert_eq!(a.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ask_flags_default_to_off_so_nothing_goes_online_or_anywhere_by_accident() {
    match cmd("ask --dry-run") {
        Command::Ask(a) => assert!(a.dry_run && !a.online && !a.alias),
        other => panic!("{other:?}"),
    }
    match cmd("ask") {
        Command::Ask(a) => assert!(!a.dry_run && !a.online && !a.alias),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_bare_path_is_a_question_not_a_root_for_ask() {
    match cmd("ask /home/me/code") {
        Command::Ask(a) => {
            assert_eq!(a.question.as_deref(), Some("/home/me/code"));
            assert!(a.roots.is_empty(), "roots must be given with --root");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ask_rejects_two_questions_and_unknown_options() {
    assert!(err("ask one two").contains("single question; put it in quotes"));
    assert!(err("ask --run").contains("unknown option '--run' for 'ask'"));
    assert!(err("ask --root").contains("--root needs a value"));
    assert!(err("ask --root=").contains("non-empty"));
    assert!(err("ask --days 5").contains("unknown option '--days'"));
}

#[test]
fn help_lists_ask_with_its_model_flag_and_dry_run() {
    let h = help_text();
    assert!(h.contains("ask [QUESTION] [-r|--repo NAME] [--groq] [--model NAME] [--explain]"));
    assert!(h.contains("Ollama"));
    assert!(h.contains("--dry-run prints the exact prompt"));
    assert!(!h.contains("so far"));
}

#[test]
fn ask_model_flag_takes_a_name_in_either_form() {
    for line in [
        "ask --model qwen2.5:1.5b",
        "ask --model=qwen2.5:1.5b",
        "ask hello --model qwen2.5:1.5b",
    ] {
        match cmd(line) {
            Command::Ask(a) => assert_eq!(a.model.as_deref(), Some("qwen2.5:1.5b"), "{line}"),
            other => panic!("{other:?}"),
        }
    }
    match cmd("ask --model library/llama3.2:1b --dry-run") {
        Command::Ask(a) => {
            assert_eq!(a.model.as_deref(), Some("library/llama3.2:1b"));
            assert!(a.dry_run);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ask_has_no_model_unless_asked_so_the_config_decides() {
    match cmd("ask") {
        Command::Ask(a) => assert_eq!(a.model, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn ask_model_flag_rejects_missing_empty_and_odd_names() {
    assert!(err("ask --model").contains("--model needs a value"));
    assert!(err("ask --model=").contains("not a valid model name"));
    assert!(err("ask --model -rf").contains("not a valid model name"));
    assert!(err("ask --model a..b").contains("not a valid model name"));
    assert!(err("ask --model has;semi").contains("not a valid model name"));
    assert!(err("ask --model $(x)").contains("not a valid model name"));
}

#[test]
fn model_is_only_an_option_of_ask() {
    assert!(err("status --model x").contains("unknown option"));
    assert!(err("github --model x").contains("unknown option"));
}

#[test]
fn ask_show_rejected_is_off_by_default_and_a_plain_flag() {
    match cmd("ask") {
        Command::Ask(a) => assert!(!a.show_rejected),
        other => panic!("{other:?}"),
    }
    match cmd("ask --show-rejected") {
        Command::Ask(a) => assert!(a.show_rejected),
        other => panic!("{other:?}"),
    }
    assert!(err("status --show-rejected").contains("unknown option"));
    assert!(help_text().contains("--show-rejected"));
}

#[test]
fn index_and_files_commands_parse_and_validate() {
    match cmd("index --root /a /b") {
        Command::Index(r) => assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]),
        other => panic!("{other:?}"),
    }

    match cmd("files search needle --ext .RS --limit 15") {
        Command::FilesSearch(s) => {
            assert_eq!(s.query, "needle");
            assert_eq!(s.ext.as_deref(), Some("rs"));
            assert_eq!(s.limit, 15);
        }
        other => panic!("{other:?}"),
    }

    match cmd("files search foo") {
        Command::FilesSearch(s) => {
            assert_eq!(s.query, "foo");
            assert_eq!(s.ext, None);
            assert_eq!(s.limit, 50);
        }
        other => panic!("{other:?}"),
    }

    match cmd("files duplicates --min-size 1024") {
        Command::FilesDuplicates(d) => assert_eq!(d.min_size, 1024),
        other => panic!("{other:?}"),
    }
    match cmd("files duplicates") {
        Command::FilesDuplicates(d) => assert_eq!(d.min_size, 1),
        other => panic!("{other:?}"),
    }

    assert!(err("files").contains("needs a subcommand"));
    assert!(err("files nope").contains("unknown 'files' subcommand"));
    assert!(err("files search").contains("non-empty query"));
    assert!(err("files search a b").contains("single query"));
    assert!(err("files search a --limit 0").contains("--limit"));
    assert!(err("files search a --ext /").contains("--ext"));
    assert!(err("files duplicates --min-size nope").contains("--min-size"));
    assert!(err("files duplicates extra").contains("unexpected argument"));
}

#[test]
fn recent_command_accepts_limit_and_rejects_bad_limits() {
    match cmd("recent") {
        Command::Recent(r) => {
            assert_eq!(r.limit, None);
            assert!(r.roots.is_empty());
        }
        other => panic!("{other:?}"),
    }
    match cmd("recent --limit 5 --root /a /b") {
        Command::Recent(r) => {
            assert_eq!(r.limit, Some(5));
            assert_eq!(r.roots, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
        }
        other => panic!("{other:?}"),
    }
    assert!(err("recent --limit 0").contains("--limit"));
    assert!(err("recent --limit 51").contains("--limit"));
    assert!(err("recent --limit nope").contains("--limit"));
    assert!(err("repos --limit 3").contains("unknown option"));
}

#[test]
fn completions_and_man_parse_and_reject_bad_arguments() {
    assert_eq!(cmd("completions bash"), Command::Completions(Shell::Bash));
    assert_eq!(cmd("completions zsh"), Command::Completions(Shell::Zsh));
    assert_eq!(cmd("completions fish"), Command::Completions(Shell::Fish));
    assert_eq!(cmd("man"), Command::Man);

    assert!(err("completions").contains("needs a shell name"));
    assert!(err("completions pwsh").contains("unknown shell"));
    assert!(err("completions bash extra").contains("single shell name"));
    assert!(err("man extra").contains("'man' takes no arguments"));
}

#[test]
fn man_page_and_completions_include_every_command_subcommand_and_flag() {
    let man = man_page();
    let help = help_text();
    let bash = completions(Shell::Bash);
    let zsh = completions(Shell::Zsh);
    let fish = completions(Shell::Fish);

    // Output stability across calls.
    assert_eq!(man, man_page());
    assert_eq!(help, help_text());
    assert_eq!(bash, completions(Shell::Bash));
    assert_eq!(zsh, completions(Shell::Zsh));
    assert_eq!(fish, completions(Shell::Fish));

    assert!(man.starts_with(".TH ARES 1 "));
    assert!(man.contains(".SH NAME"));
    assert!(man.contains(".SH SYNOPSIS"));
    assert!(man.contains(".SH COMMANDS"));
    assert!(bash.contains("complete -F _ares_complete ares"));
    assert!(zsh.starts_with("#compdef ares\n"));
    assert!(fish.contains("complete -c ares "));

    let subcommands = [
        "search",
        "duplicates",
        "print-unit",
        "install",
        "uninstall",
        "bash",
        "zsh",
        "fish",
    ];
    let all_flags = [
        "--config",
        "--voice",
        "-h",
        "--help",
        "-V",
        "--version",
        "--dirty",
        "--root",
        "--interval",
        "--since",
        "--days",
        "--online",
        "--all",
        "--limit",
        "--model",
        "--explain",
        "--dry-run",
        "--alias",
        "--show-rejected",
        "--ext",
        "--min-size",
        "--yes",
    ];

    for c in COMMANDS {
        assert!(help.contains(c), "help missing {c}");
        assert!(man.contains(c), "man missing {c}");
        assert!(bash.contains(c), "bash completions missing {c}");
        assert!(zsh.contains(c), "zsh completions missing {c}");
        assert!(fish.contains(c), "fish completions missing {c}");
    }
    for sub in subcommands {
        assert!(man.contains(sub), "man missing subcommand {sub}");
        assert!(bash.contains(sub), "bash missing subcommand {sub}");
        assert!(zsh.contains(sub), "zsh missing subcommand {sub}");
        assert!(fish.contains(sub), "fish missing subcommand {sub}");
    }
    for flag in all_flags {
        let escaped = if flag.starts_with("--") {
            flag.replace("--", "\\-\\-")
        } else {
            flag.replace('-', "\\-")
        };
        assert!(man.contains(&escaped), "man missing escaped flag {flag}");
        if let Some(long) = flag.strip_prefix("--") {
            assert!(bash.contains(flag), "bash missing flag {flag}");
            assert!(zsh.contains(flag), "zsh missing flag {flag}");
            assert!(
                fish.contains(&format!("-l {long}")),
                "fish missing flag -l {long}"
            );
        } else {
            let short = flag.trim_start_matches('-');
            assert!(bash.contains(flag), "bash missing {flag}");
            assert!(zsh.contains(flag), "zsh missing {flag}");
            assert!(fish.contains(&format!("-s {short}")), "fish missing {flag}");
        }
    }
}

#[test]
fn completions_and_man_only_print_to_stdout_and_touch_nothing_on_disk() {
    let t = crate::tests::util::TempDir::new();
    let gh = crate::tests::util::FakeGh::new(&[]);
    let env = crate::app::Env {
        home: None,
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_000,
        gh_program: gh.program.clone(),
        notify_program: std::path::PathBuf::from("/nonexistent/notify-send"),
        curl_program: std::path::PathBuf::from("/nonexistent/curl"),
        secret_tool_program: std::path::PathBuf::from("/nonexistent/secret-tool"),
        groq_api_key: None,
        stdin_is_tty: false,
        stdout_is_tty: false,
        stderr_is_tty: false,
        no_color: false,
        term_is_dumb: false,
        utf8_locale: false,
    };

    for cmd_args in [
        &["completions", "bash"][..],
        &["completions", "zsh"][..],
        &["completions", "fish"][..],
        &["man"][..],
    ] {
        let args: Vec<String> = cmd_args.iter().map(|s| s.to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = crate::app::run(&args, &env, &mut out, &mut err);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        assert!(!out.is_empty());
        assert!(err.is_empty());
    }
    assert!(!t.path().join("cfg").exists());
    assert!(!t.path().join("data").exists());
    assert!(gh.calls().is_empty());
}

#[test]
fn note_parses_show_save_clear_and_rejects_conflicts() {
    assert_eq!(
        cmd("note"),
        Command::Note(NoteArgs {
            repo: None,
            text: None,
            clear: false
        })
    );
    assert_eq!(
        cmd("note --clear"),
        Command::Note(NoteArgs {
            repo: None,
            text: None,
            clear: true
        })
    );
    assert_eq!(
        parse(&["note".into(), "finish docs".into()])
            .unwrap()
            .command,
        Command::Note(NoteArgs {
            repo: None,
            text: Some("finish docs".into()),
            clear: false
        })
    );
    assert!(err("note --clear oops").contains("cannot be combined"));
    assert!(err("note one two").contains("single text argument"));
    assert!(err("note --bogus").contains("unknown option"));
}

#[test]
fn note_parses_repo_flag_long_short_and_rejects_invalid() {
    assert_eq!(
        parse(&[
            "note".into(),
            "--repo".into(),
            "webshop".into(),
            "ship it".into()
        ])
        .unwrap()
        .command,
        Command::Note(NoteArgs {
            repo: Some("webshop".into()),
            text: Some("ship it".into()),
            clear: false,
        })
    );
    assert_eq!(
        cmd("note --repo=blog-engine --clear"),
        Command::Note(NoteArgs {
            repo: Some("blog-engine".into()),
            text: None,
            clear: true,
        })
    );
    assert_eq!(
        cmd("note -r chess"),
        Command::Note(NoteArgs {
            repo: Some("chess".into()),
            text: None,
            clear: false,
        })
    );
    assert_eq!(
        cmd("note -r=weather"),
        Command::Note(NoteArgs {
            repo: Some("weather".into()),
            text: None,
            clear: false,
        })
    );
    assert!(err("note --repo").contains("needs a value"));
    assert!(err("note -r").contains("needs a value"));
    assert!(err("note --repo=").contains("non-empty"));
    assert!(err("note -r a --repo b").contains("only be given once"));

    let help = help_text();
    assert!(help.contains("[-r|--repo NAME]"), "{help}");
    let man = man_page();
    assert!(man.contains("\\-r, \\-\\-repo NAME"), "{man}");
    let bash = completions(Shell::Bash);
    assert!(bash.contains("-r --repo --clear"), "{bash}");
    let zsh = completions(Shell::Zsh);
    assert!(zsh.contains("'(-r --repo)'{-r,--repo}"), "{zsh}");
    assert!(zsh.contains(":repo: "), "{zsh}");
    let fish = completions(Shell::Fish);
    assert!(fish.contains("-s r -l repo -r"), "{fish}");
}

#[test]
fn park_and_unpark_parse_cwd_and_repo_flags_and_appear_in_docs() {
    assert_eq!(cmd("park"), Command::Park(ParkArgs { repo: None }));
    assert_eq!(cmd("unpark"), Command::Unpark(ParkArgs { repo: None }));
    assert_eq!(
        cmd("park --repo webshop"),
        Command::Park(ParkArgs {
            repo: Some("webshop".into()),
        })
    );
    assert_eq!(
        cmd("park -r=blog-engine"),
        Command::Park(ParkArgs {
            repo: Some("blog-engine".into()),
        })
    );
    assert_eq!(
        cmd("unpark -r chess-bot"),
        Command::Unpark(ParkArgs {
            repo: Some("chess-bot".into()),
        })
    );
    assert_eq!(
        cmd("unpark --repo=weather-cli"),
        Command::Unpark(ParkArgs {
            repo: Some("weather-cli".into()),
        })
    );

    assert!(err("park --repo").contains("needs a value"));
    assert!(err("unpark -r").contains("needs a value"));
    assert!(err("park --repo=").contains("non-empty"));
    assert!(err("park -r a --repo b").contains("only be given once"));
    assert!(err("park extra").contains("unexpected argument"));
    assert!(err("unpark --bogus").contains("unknown option"));

    let help = help_text();
    assert!(help.contains("park [-r|--repo NAME]"), "{help}");
    assert!(help.contains("unpark [-r|--repo NAME]"), "{help}");
    let man = man_page();
    assert!(man.contains(".B ares park"), "{man}");
    assert!(man.contains(".B ares unpark"), "{man}");
    for sh in [Shell::Bash, Shell::Zsh, Shell::Fish] {
        let c = completions(sh);
        assert!(c.contains("park") && c.contains("unpark"), "{sh:?}: {c}");
    }
}

#[test]
fn ask_parses_repo_flag_long_short_and_rejects_invalid() {
    assert_eq!(
        cmd("ask --repo webshop"),
        Command::Ask(AskArgs {
            repo: Some("webshop".into()),
            ..AskArgs::default()
        })
    );
    assert_eq!(
        cmd("ask -r=blog-engine"),
        Command::Ask(AskArgs {
            repo: Some("blog-engine".into()),
            ..AskArgs::default()
        })
    );
    assert!(err("ask --repo").contains("needs a value"));
    assert!(err("ask -r").contains("needs a value"));
    assert!(err("ask --repo=").contains("non-empty"));
    assert!(err("ask -r a --repo b").contains("only be given once"));
}

#[test]
fn ask_groq_and_key_subcommands_parse_and_appear_in_docs() {
    assert_eq!(
        cmd("ask --groq hello"),
        Command::Ask(AskArgs {
            question: Some("hello".into()),
            groq: true,
            ..AskArgs::default()
        })
    );
    assert_eq!(
        cmd("key set groq"),
        Command::Key(KeyAction::Set {
            name: "groq".into()
        })
    );
    assert_eq!(cmd("key status"), Command::Key(KeyAction::Status));
    assert_eq!(
        cmd("key remove groq"),
        Command::Key(KeyAction::Remove {
            name: "groq".into()
        })
    );
    assert!(err("key").contains("subcommand"));
    assert!(err("key set other").contains("unknown key name"));
    assert!(err("key remove other").contains("unknown key name"));
    assert!(err("key status extra").contains("unexpected argument"));

    let help = help_text();
    assert!(help.contains("--groq"), "{help}");
    assert!(
        help.contains("key set groq | status | remove groq"),
        "{help}"
    );
    let man = man_page();
    assert!(man.contains("\\-\\-groq"), "{man}");
    assert!(man.contains(".B ares key"), "{man}");
    for sh in [Shell::Bash, Shell::Zsh, Shell::Fish] {
        let c = completions(sh);
        assert!(c.contains("groq") && c.contains("key"), "{sh:?}: {c}");
    }
}
