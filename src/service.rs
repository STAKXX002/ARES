//! Systemd user service unit generation, installation, and removal.
//!
//! `ares service print-unit` prints the unit without touching disk.
//! `ares service install` and `ares service uninstall` refuse unless `--yes` is
//! explicitly passed, never invoke `systemctl`, and touch only
//! `~/.config/systemd/user/ares.service` (or `$XDG_CONFIG_HOME/systemd/user/ares.service`).

use crate::config;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Inputs needed to render `ares.service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitSpec {
    pub exe_path: PathBuf,
    pub config_path: Option<PathBuf>,
    pub data_dir: PathBuf,
}

/// Resolve the systemd user unit path: `$XDG_CONFIG_HOME/systemd/user/ares.service`
/// when `XDG_CONFIG_HOME` is an absolute non-empty path, else `~/.config/systemd/user/ares.service`.
pub fn unit_path_from(xdg_config_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = match xdg_config_home {
        Some(x) if !x.is_empty() && Path::new(x).is_absolute() => PathBuf::from(x),
        _ => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".config"),
    };
    Some(base.join("systemd").join("user").join("ares.service"))
}

/// Resolve ARES's data directory (`$XDG_DATA_HOME/ares` or `~/.local/share/ares`).
pub fn data_dir_from(xdg_data_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    config::data_path_from(xdg_data_home, home).and_then(|p| p.parent().map(Path::to_path_buf))
}

fn validate_path_text(p: &Path, label: &str) -> Result<String, String> {
    let s = p
        .to_str()
        .ok_or_else(|| format!("{label} is not valid UTF-8"))?;
    if s.is_empty() {
        return Err(format!("{label} is empty"));
    }
    if s.chars().any(crate::redact::is_terminal_unsafe) {
        return Err(format!("{label} contains control characters"));
    }
    Ok(s.to_string())
}

fn systemd_escape_arg(raw: &str) -> String {
    let pct = raw.replace('%', "%%");
    let needs_quotes = pct
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '\\' || c == '\'');
    if !needs_quotes {
        return pct;
    }
    let mut out = String::with_capacity(pct.len() + 4);
    out.push('"');
    for ch in pct.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Render a hardened systemd user unit for `ares watch`.
pub fn render_unit(spec: &UnitSpec) -> Result<String, String> {
    let exe = validate_path_text(&spec.exe_path, "executable path")?;
    let data_dir = validate_path_text(&spec.data_dir, "data directory path")?;
    let mut exec_parts = vec![systemd_escape_arg(&exe)];
    if let Some(cfg) = &spec.config_path {
        let cfg_s = validate_path_text(cfg, "config path")?;
        exec_parts.push("--config".to_string());
        exec_parts.push(systemd_escape_arg(&cfg_s));
    }
    exec_parts.push("watch".to_string());
    let exec_start = exec_parts.join(" ");
    let rw_path = systemd_escape_arg(&data_dir);

    Ok(format!(
        "[Unit]
Description=ARES local repository monitor
Documentation=https://github.com/STAKXX002/ARES

[Service]
Type=simple
ExecStart={exec_start}
Restart=on-failure
RestartSec=30s
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths={rw_path}
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX
MemoryMax=100M
CPUQuota=20%
Nice=10
IOSchedulingClass=idle

[Install]
WantedBy=default.target
"
    ))
}

/// Write only `unit_path`, refusing without `yes` after previewing path and contents.
pub fn install_unit(
    unit_path: &Path,
    unit_body: &str,
    yes: bool,
    out: &mut dyn Write,
) -> Result<bool, String> {
    let _ = writeln!(out, "Unit path: {}", unit_path.display());
    let _ = writeln!(out);
    let _ = write!(out, "{unit_body}");
    if !yes {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Not installed. Re-run with --yes to write {}.",
            unit_path.display()
        );
        return Ok(false);
    }

    let parent = unit_path
        .parent()
        .ok_or_else(|| format!("invalid unit path: {}", unit_path.display()))?;
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "refusing to write under symlink directory {}",
                parent.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        Err(e) => return Err(format!("cannot inspect {}: {e}", parent.display())),
    }

    if let Ok(meta) = fs::symlink_metadata(unit_path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to overwrite symlink at {}",
                unit_path.display()
            ));
        }
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o644)
        .open(unit_path)
        .map_err(|e| format!("cannot write {}: {e}", unit_path.display()))?;
    file.write_all(unit_body.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", unit_path.display()))?;
    fs::set_permissions(unit_path, fs::Permissions::from_mode(0o644))
        .map_err(|e| format!("cannot set permissions on {}: {e}", unit_path.display()))?;

    let _ = writeln!(out);
    let _ = writeln!(out, "Installed {}", unit_path.display());
    let _ = writeln!(out, "Run these commands to enable and start it:");
    let _ = writeln!(out, "  systemctl --user daemon-reload");
    let _ = writeln!(out, "  systemctl --user enable --now ares.service");
    Ok(true)
}

/// Remove only `unit_path`, refusing without `yes` after previewing path and contents.
pub fn uninstall_unit(unit_path: &Path, yes: bool, out: &mut dyn Write) -> Result<bool, String> {
    let _ = writeln!(out, "Unit path: {}", unit_path.display());
    let exists = match fs::symlink_metadata(unit_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to remove symlink at {}",
                    unit_path.display()
                ));
            }
            if let Ok(contents) = fs::read_to_string(unit_path) {
                let _ = writeln!(out);
                let _ = write!(out, "{contents}");
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let _ = writeln!(out, "(unit file does not exist)");
            false
        }
        Err(e) => return Err(format!("cannot inspect {}: {e}", unit_path.display())),
    };

    if !yes {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Not removed. Re-run with --yes to remove {}.",
            unit_path.display()
        );
        return Ok(false);
    }

    if !exists {
        return Err(format!("unit file not found: {}", unit_path.display()));
    }

    fs::remove_file(unit_path)
        .map_err(|e| format!("cannot remove {}: {e}", unit_path.display()))?;

    let _ = writeln!(out);
    let _ = writeln!(out, "Removed {}", unit_path.display());
    let _ = writeln!(out, "Run these commands to stop and reload systemd:");
    let _ = writeln!(out, "  systemctl --user disable --now ares.service");
    let _ = writeln!(out, "  systemctl --user daemon-reload");
    Ok(true)
}
