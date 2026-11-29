//! An opt-in LaunchAgent can observe factory coverage while Codex is stopped.

use super::{open, status, Result};
use clap::Subcommand;
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LABEL: &str = "io.github.alexandersumer.workctl.software-factory";
const APPLESCRIPT: &str = r#"on run argv
    display notification (item 1 of argv) with title "Software factory"
end run"#;

#[derive(Debug, Subcommand)]
pub(super) enum Action {
    /// Show the LaunchAgent definition for the currently installed executable.
    Plist,
    /// Evaluate health; optionally notify once when an alert changes.
    Tick {
        #[arg(long)]
        notify: bool,
    },
    /// Install and start the generated watchdog in the current macOS account.
    Install {
        /// Apply installation; without this flag, print the definition.
        #[arg(long)]
        apply: bool,
    },
}

fn escape(value: &Path) -> Result<String> {
    Ok(value
        .to_str()
        .ok_or("watchdog requires UTF-8 paths")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

fn definition(workspace: &Path, executable: &Path) -> Result<String> {
    let workspace = escape(workspace)?;
    let executable = escape(executable)?;
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{executable}</string><string>factory</string>
        <string>--workspace</string><string>{workspace}</string>
        <string>watchdog</string><string>tick</string><string>--notify</string>
    </array>
    <key>RunAtLoad</key><true/>
    <key>StartInterval</key><integer>300</integer>
</dict>
</plist>
"#
    ))
}

pub(super) fn run(workspace: &Path, command: Action, now: i64) -> Result<Value> {
    let workspace = workspace.canonicalize()?;
    match command {
        Action::Tick { notify } => tick(&workspace, notify, now),
        Action::Plist | Action::Install { apply: false } => {
            let contents = definition(&workspace, &std::env::current_exe()?)?;
            Ok(json!({"label":LABEL,"plist":contents}))
        }
        Action::Install { apply: true } => install(&workspace),
    }
}

fn tick(workspace: &Path, notify: bool, now: i64) -> Result<Value> {
    let mut conn = open(workspace, now)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let report = status(&tx, now)?;
    let alerts = report["alerts"]
        .as_array()
        .ok_or("health report is missing alerts")?;
    let serialized = serde_json::to_string(alerts)?;
    let previous: Option<String> = tx
        .query_row("SELECT value FROM watchdog WHERE key='alerts'", [], |r| {
            r.get(0)
        })
        .optional()?;
    if !notify
        || previous.as_deref() == Some(&serialized)
        || previous.is_none() && alerts.is_empty()
    {
        tx.commit()?;
        return Ok(report);
    }
    if !cfg!(target_os = "macos") {
        return Err("desktop notifications require macOS".into());
    }
    let message = if alerts.is_empty() {
        "Scheduled delivery checks recovered".into()
    } else {
        alerts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let result = Command::new("/usr/bin/osascript")
        .args(["-e", APPLESCRIPT, "--", &message])
        .output()?;
    if !result.status.success() {
        return Err("macOS rejected the watchdog notification".into());
    }
    tx.execute("INSERT INTO watchdog VALUES('alerts',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [serialized])?;
    tx.commit()?;
    Ok(report)
}

fn install(workspace: &Path) -> Result<Value> {
    if !cfg!(target_os = "macos") {
        return Err("watchdog installation requires macOS".into());
    }
    let uid = unsafe { libc::geteuid() };
    let home = account_home(uid)?;
    let agents = home.join("Library/LaunchAgents");
    fs::create_dir_all(&agents)?;
    if !fs::symlink_metadata(&agents)?.is_dir() {
        return Err("LaunchAgents is not a regular directory".into());
    }
    let executable = home.join(".local/bin/workctl");
    if !executable.is_file()
        || std::env::current_exe()?.canonicalize()? != executable.canonicalize()?
    {
        return Err("run watchdog installation with the installed workctl binary".into());
    }
    let path = agents.join(format!("{LABEL}.plist"));
    let contents = definition(workspace, &executable)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && fs::read_to_string(&path)? == contents => {}
        Ok(_) => {
            return Err(
                "existing watchdog definition differs; leave it in place and inspect it".into(),
            )
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            use std::io::Write;
            let mut document = tempfile::NamedTempFile::new_in(&agents)?;
            document.write_all(contents.as_bytes())?;
            document.as_file().sync_all()?;
            document.persist_noclobber(&path)?;
        }
        Err(error) => return Err(error.into()),
    }
    let domain = format!("gui/{uid}");
    let service = format!("{domain}/{LABEL}");
    let loaded = Command::new("/bin/launchctl")
        .args(["print", &service])
        .output()?
        .status
        .success();
    if !loaded {
        let result = Command::new("/bin/launchctl")
            .args(["bootstrap", &domain])
            .arg(&path)
            .output()?;
        if !result.status.success() {
            return Err(format!(
                "cannot load watchdog: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )
            .into());
        }
    }
    if !Command::new("/bin/launchctl")
        .args(["print", &service])
        .output()?
        .status
        .success()
    {
        return Err("watchdog was not visible after installation".into());
    }
    Ok(json!({"label":LABEL,"path":path,"loaded":true}))
}

fn account_home(uid: libc::uid_t) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // Copy the account lookup immediately before invoking any other libc routine.
    let account = unsafe { libc::getpwuid(uid) };
    if account.is_null() {
        return Err("cannot find the current account's home".into());
    }
    let path = unsafe { std::ffi::CStr::from_ptr((*account).pw_dir) };
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}
