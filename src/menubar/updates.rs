//! New releases, as the popover sees them: a quiet background check, a
//! banner when there is something newer, and the update itself handed to
//! `monk update`, which already knows how to verify the download and bring
//! the service and this app along.
//!
//! Nothing here needs a Developer ID: the CLI fetches with `curl`, which sets
//! no quarantine flag, and re-signs the app bundle ad hoc.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Serialize;

use crate::update::{UpdateStatus, CURRENT_VERSION};

/// The first look waits until login has settled; after that, a few times a
/// day. `update::check(false)` keeps its own 24h cache of the API answer.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const RECHECK: Duration = Duration::from_secs(6 * 60 * 60);
const REPO_URL: &str = "https://github.com/mdportnov/monk";

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    pub current: String,
    pub latest: Option<String>,
    pub newer: bool,
    pub notes_url: Option<String>,
    pub checking: bool,
    pub installing: bool,
    /// Set when the user asked and the answer was "nothing new".
    pub up_to_date: bool,
    pub error: Option<String>,
    /// `monk update` finished, but this process is still the old app.
    pub restart_needed: bool,
}

impl UpdateView {
    pub fn new() -> Self {
        Self { current: CURRENT_VERSION.to_string(), ..Default::default() }
    }

    pub fn apply_check(&mut self, result: Result<UpdateStatus, String>, asked: bool) {
        self.checking = false;
        match result {
            Ok(status) => {
                self.latest = Some(status.latest);
                self.newer = status.newer;
                self.notes_url = Some(format!("{REPO_URL}/releases/tag/{}", status.tag));
                self.up_to_date = asked && !status.newer;
                self.error = None;
            }
            // A failed background check stays silent; one the user asked for
            // says why.
            Err(e) if asked => self.error = Some(e),
            Err(e) => tracing::info!(error = %e, "update check failed"),
        }
    }
}

pub fn releases_url() -> String {
    format!("{REPO_URL}/releases")
}

/// Checks now and then every few hours, for as long as the app runs.
pub fn spawn_periodic(send: impl Fn(Result<UpdateStatus, String>) + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK_DELAY);
        loop {
            send(crate::update::check(false).map_err(|e| e.to_string()));
            std::thread::sleep(RECHECK);
        }
    });
}

pub fn check_now(send: impl FnOnce(Result<UpdateStatus, String>) + Send + 'static) {
    std::thread::spawn(move || send(crate::update::check(true).map_err(|e| e.to_string())));
}

/// Runs `monk update` from the CLI the user installed. It replaces the CLI,
/// refreshes the service (macOS asks for the admin password) and rebuilds
/// this app, stopping the running copy on the way; the child gets its own
/// process group so that stop does not take it down too.
pub fn install(send: impl FnOnce(Result<(), String>) + Send + 'static) {
    std::thread::spawn(move || send(run_update()));
}

fn run_update() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let cli = cli_binary().map_err(|e| e.to_string())?;
    let log = crate::paths::user_cache_dir().map_err(|e| e.to_string())?.join("menubar-update.log");
    let out = fs_err::File::create(&log).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let status = Command::new(&cli)
        .arg("update")
        .stdin(Stdio::null())
        .stdout(out.into_parts().0)
        .stderr(err.into_parts().0)
        .process_group(0)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(());
    }
    let text = fs_err::read_to_string(&log).unwrap_or_default();
    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("monk update failed");
    Err(last.trim().to_string())
}

/// After an update this copy is stale: start the fresh one and leave.
pub fn relaunch() {
    use std::os::unix::process::CommandExt;
    let Ok(cli) = cli_binary() else { return };
    let script =
        format!("sleep 1; '{}' menubar install", cli.to_string_lossy().replace('\'', r"'\''"));
    let spawned = Command::new("/bin/sh")
        .args(["-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not relaunch the menu bar app");
    }
}

pub fn open_url(url: &str) {
    if let Err(e) = Command::new("open").arg(url).stdin(Stdio::null()).spawn() {
        tracing::warn!(error = %e, "could not open {url}");
    }
}

/// The `monk` the user runs in a shell. A GUI app has no shell PATH, so the
/// places the installers write to are tried in turn; failing all of them,
/// the copy inside the bundle updates itself.
fn cli_binary() -> crate::Result<PathBuf> {
    let home = crate::paths::user_home()?;
    let candidates = [
        home.join(".local/bin/monk"),
        PathBuf::from("/usr/local/bin/monk"),
        PathBuf::from("/opt/homebrew/bin/monk"),
        home.join(".cargo/bin/monk"),
    ];
    match candidates.into_iter().find(|p| p.is_file()) {
        Some(p) => Ok(p),
        None => Ok(std::env::current_exe()?),
    }
}
