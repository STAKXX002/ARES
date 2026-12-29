use crate::app::{run, Env};
use crate::cli::{parse, Command, ServiceAction, ServiceArgs};
use crate::service::{render_unit, UnitSpec};
use crate::tests::util::{FakeGh, TempDir};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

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

fn temp_home_env(t: &TempDir) -> Env {
    let gh = FakeGh::new(&[]);
    Env {
        home: Some(t.path().to_path_buf()),
        xdg_config_home: None,
        xdg_data_home: None,
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_000,
        gh_program: gh.program,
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
    }
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) {
    if !root.exists() {
        return;
    }
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn cli_parses_service_subcommands_and_rejects_bad_args() {
    assert_eq!(
        parse(&["service".into(), "print-unit".into()])
            .unwrap()
            .command,
        Command::Service(ServiceArgs {
            action: ServiceAction::PrintUnit,
            yes: false,
        })
    );
    assert_eq!(
        parse(&["service".into(), "install".into()])
            .unwrap()
            .command,
        Command::Service(ServiceArgs {
            action: ServiceAction::Install,
            yes: false,
        })
    );
    assert_eq!(
        parse(&["service".into(), "install".into(), "--yes".into()])
            .unwrap()
            .command,
        Command::Service(ServiceArgs {
            action: ServiceAction::Install,
            yes: true,
        })
    );
    assert_eq!(
        parse(&["service".into(), "uninstall".into(), "--yes".into()])
            .unwrap()
            .command,
        Command::Service(ServiceArgs {
            action: ServiceAction::Uninstall,
            yes: true,
        })
    );
    assert!(parse(&["service".into()]).is_err());
    assert!(parse(&["service".into(), "enable".into()]).is_err());
    assert!(parse(&["service".into(), "print-unit".into(), "--yes".into()]).is_err());
    assert!(parse(&["service".into(), "install".into(), "--force".into()]).is_err());
    assert!(parse(&["service".into(), "uninstall".into(), "extra".into()]).is_err());
}

#[test]
fn golden_systemd_user_unit_and_online_address_family_toggle() {
    let offline_spec = UnitSpec {
        exe_path: PathBuf::from("/usr/local/bin/ares"),
        config_path: None,
        data_dir: PathBuf::from("/home/alice/.local/share/ares"),
    };
    let expected_offline = "\
[Unit]
Description=ARES local repository monitor
Documentation=https://github.com/STAKXX002/ARES

[Service]
Type=simple
ExecStart=/usr/local/bin/ares watch
Restart=on-failure
RestartSec=30s
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=/home/alice/.local/share/ares
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX
MemoryMax=100M
CPUQuota=20%
Nice=10
IOSchedulingClass=idle

[Install]
WantedBy=default.target
";
    assert_eq!(render_unit(&offline_spec).unwrap(), expected_offline);

    let custom_cfg_spec = UnitSpec {
        config_path: Some(PathBuf::from("/home/alice/.config/ares/custom config.toml")),
        ..offline_spec
    };
    let rendered_cfg = render_unit(&custom_cfg_spec).unwrap();
    assert!(rendered_cfg.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(!rendered_cfg.contains("AF_INET"));
    assert!(rendered_cfg.contains(
        "ExecStart=/usr/local/bin/ares --config \"/home/alice/.config/ares/custom config.toml\" watch\n"
    ));

    // Reject control characters in paths so systemd unit directives cannot be injected.
    let bad = UnitSpec {
        exe_path: PathBuf::from("/usr/bin/ares"),
        config_path: None,
        data_dir: PathBuf::from("/tmp/bad\nUser=root"),
    };
    assert!(render_unit(&bad).is_err());
}

#[test]
fn print_unit_outputs_only_unit_and_stays_offline_with_old_online_every() {
    let t = TempDir::new();
    let env = temp_home_env(&t);

    let (c1, o1, e1) = run_cli(&env, &["service", "print-unit"]);
    assert_eq!(c1, 0, "{e1}");
    assert!(o1.starts_with("[Unit]\n"));
    assert!(o1.ends_with("WantedBy=default.target\n"));
    assert!(o1.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(!o1.contains("AF_INET"));
    assert!(o1.contains(&format!(
        "ReadWritePaths={}\n",
        t.path().join(".local/share/ares").display()
    )));
    assert!(!t.path().join(".config").exists());

    fs::create_dir_all(t.path().join(".config/ares")).unwrap();
    fs::write(
        t.path().join(".config/ares/config.toml"),
        "[watch]\nonline_every = 3\n",
    )
    .unwrap();
    let (c2, o2, e2) = run_cli(&env, &["service", "print-unit"]);
    assert_eq!(c2, 0, "{e2}");
    assert!(o2.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(!o2.contains("AF_INET"));
    assert!(
        e2.contains("online_every") && e2.contains("ignored"),
        "{e2}"
    );
}

#[test]
fn install_and_uninstall_require_yes_and_touch_only_the_single_unit_file() {
    let t = TempDir::new();
    let env = temp_home_env(&t);
    let expected_unit_path = t.path().join(".config/systemd/user/ares.service");

    // Refuses install without --yes, after showing path and contents.
    let (code_no, out_no, err_no) = run_cli(&env, &["service", "install"]);
    assert_eq!(code_no, 2, "{err_no}");
    assert!(err_no.is_empty());
    assert!(out_no.contains(&expected_unit_path.display().to_string()));
    assert!(out_no.contains("NoNewPrivileges=yes"));
    assert!(out_no.contains("--yes"));
    assert!(!expected_unit_path.exists());
    let mut files = Vec::new();
    collect_files(t.path(), &mut files);
    assert!(
        files.is_empty(),
        "install without --yes wrote files: {files:?}"
    );

    // Installs only the one file with --yes, and prints systemctl commands.
    let (code_yes, out_yes, err_yes) = run_cli(&env, &["service", "install", "--yes"]);
    assert_eq!(code_yes, 0, "{err_yes}");
    assert!(out_yes.contains("systemctl --user daemon-reload"));
    assert!(out_yes.contains("systemctl --user enable --now ares.service"));
    assert!(expected_unit_path.is_file());
    let mode = fs::metadata(&expected_unit_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644);
    files.clear();
    collect_files(t.path(), &mut files);
    assert_eq!(files, vec![expected_unit_path.clone()]);

    // Refuses uninstall without --yes, after showing path and unit contents.
    let (u_no, u_out_no, u_err_no) = run_cli(&env, &["service", "uninstall"]);
    assert_eq!(u_no, 2, "{u_err_no}");
    assert!(u_out_no.contains(&expected_unit_path.display().to_string()));
    assert!(u_out_no.contains("ProtectSystem=strict"));
    assert!(u_out_no.contains("--yes"));
    assert!(expected_unit_path.exists());

    // Removes only the one file with --yes, and prints systemctl commands.
    let sibling = t.path().join(".config/systemd/user/keep-me.service");
    fs::write(&sibling, "# user unit\n").unwrap();
    let (u_yes, u_out_yes, u_err_yes) = run_cli(&env, &["service", "uninstall", "--yes"]);
    assert_eq!(u_yes, 0, "{u_err_yes}");
    assert!(u_out_yes.contains("systemctl --user disable --now ares.service"));
    assert!(u_out_yes.contains("systemctl --user daemon-reload"));
    assert!(!expected_unit_path.exists());
    assert!(sibling.exists());

    // Uninstalling again fails cleanly.
    let (u_again, _, u_err_again) = run_cli(&env, &["service", "uninstall", "--yes"]);
    assert_eq!(u_again, 1);
    assert!(u_err_again.contains("unit file not found"));
}

#[test]
fn install_refuses_symlink_parent_directory() {
    let t = TempDir::new();
    let env = temp_home_env(&t);
    let real_dir = t.path().join("real-user-dir");
    fs::create_dir_all(&real_dir).unwrap();
    let systemd_dir = t.path().join(".config/systemd");
    fs::create_dir_all(&systemd_dir).unwrap();
    std::os::unix::fs::symlink(&real_dir, systemd_dir.join("user")).unwrap();

    let (code, _, err) = run_cli(&env, &["service", "install", "--yes"]);
    assert_eq!(code, 1);
    assert!(err.contains("symlink directory"), "{err}");
    assert!(!real_dir.join("ares.service").exists());
}
