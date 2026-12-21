//! macOS menu bar companion: a native NSStatusItem showing the current
//! session state, a one-click start of the default routine and the rest of
//! the routines one level down.
//!
//! Architecture: the tao event loop owns the tray and menu on the main
//! thread; a worker thread with its own single-thread tokio runtime polls
//! the daemon over IPC and ships `Snapshot`s back through the event-loop
//! proxy. Menu clicks arrive through the same proxy as user events.

mod agent;
mod bundle;
mod icon;
mod native;
mod notify;
mod popover;
mod updates;

pub use agent::{
    install as install_agent, spawn_now as launch_detached, uninstall_and_stop as uninstall_agent,
};
pub use bundle::is_bundled;

/// What `monk doctor` and `monk update` need to know about the menu bar app
/// without reaching into its internals.
#[derive(Debug, Clone)]
pub struct Status {
    /// The LaunchAgent that starts it at login is registered.
    pub login_item: bool,
    /// Path of the installed `monk.app`, if it exists.
    pub bundle: Option<std::path::PathBuf>,
    /// The installed bundle was built by a different version of monk.
    pub stale: bool,
    /// An instance is up right now.
    pub running: bool,
}

pub fn status() -> Status {
    let bundle = bundle::app_path().ok().filter(|p| p.exists());
    Status {
        login_item: agent::installed(),
        stale: bundle.is_some() && bundle::is_stale(),
        running: running_pid().is_some(),
        bundle,
    }
}

/// Rebuilds the bundle around the current binary and restarts the app, so an
/// upgraded CLI does not leave an old menu bar app running forever. No-op
/// when the menu bar app was never installed.
pub fn refresh_after_update(version: &str) -> Result<bool> {
    let status = status();
    if status.bundle.is_none() {
        return Ok(false);
    }
    require_user_session()?;
    stop_running();
    let bin = bundle::install_as(version)?;
    // Put it back the way the user had it: a login item stays a login item,
    // and an app they started by hand is only restarted if it was up.
    if status.login_item {
        agent::register(&bin)?;
    } else if status.running {
        agent::spawn_now()?;
    }
    Ok(true)
}

use std::sync::mpsc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use self::icon::Mark;
use self::notify::{Kind, Notifier};
use self::popover::{
    Action, AppView, BrandView, NextView, Popover, RoutineDraft, RoutineView, ScheduleDraft,
    SessionView, View,
};
use crate::ipc::{self, HardModeInfo, ModeSummary, Request, Response};
use crate::session::{Session, SessionState};
use crate::{Error, Result};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const FULL_REFRESH: Duration = Duration::from_secs(30);
const FALLBACK_DURATION: Duration = Duration::from_secs(25 * 60);

#[derive(Debug)]
enum UserEvent {
    State(Box<Snapshot>),
    Tray(TrayIconEvent),
    Popover(Action),
    Rejected(String),
    Apps(Vec<AppView>),
    History(serde_json::Value),
    UpdateChecked {
        result: std::result::Result<crate::update::UpdateStatus, String>,
        asked: bool,
    },
    UpdateInstalled(std::result::Result<(), String>),
    ServiceUpdated(std::result::Result<(), String>),
    Routine(Box<RoutineDraft>),
    /// A routine was saved or deleted; the editor can close.
    Saved,
}

#[derive(Debug)]
struct Snapshot {
    daemon_ok: bool,
    session: Option<Session>,
    hard: Option<HardModeInfo>,
    /// `None` = not refreshed this tick (keep the current list).
    modes: Option<Vec<ModeSummary>>,
    next_scheduled: Option<(Option<String>, Option<DateTime<Utc>>)>,
    /// The daemon's general settings; `None` when not refreshed. Kept whole
    /// because `UpdateGeneral` replaces the section, so changing one field
    /// means echoing back the rest.
    general: Option<crate::config::General>,
    /// Sum of every mode's rolling 24h usage; `None` when not refreshed.
    used_24h: Option<Duration>,
}

enum Cmd {
    Start { profile: String, duration: Duration, hard: bool },
    Extend { by: Duration },
    SetDefault { profile: String },
    SetDuration { duration: Duration },
    SetLocale { locale: String },
    LoadApps,
    LoadRoutine { name: String },
    SaveRoutine { original: Option<String>, draft: Box<RoutineDraft> },
    DeleteRoutine { name: String },
    History { key: String, since: DateTime<Utc>, until: DateTime<Utc> },
    Stop,
    Refresh,
}

pub fn run() -> Result<()> {
    require_user_session()?;
    let _lock = single_instance_lock()?;

    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let worker_proxy = event_loop.create_proxy();
    std::thread::spawn(move || worker(cmd_rx, worker_proxy));

    let tray_proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let _ = tray_proxy.send_event(UserEvent::Tray(event));
    }));
    let popover_proxy = event_loop.create_proxy();

    let mut ui = Ui::new(cmd_tx);
    ui.proxy = Some(event_loop.create_proxy());
    let update_proxy = event_loop.create_proxy();
    updates::spawn_periodic(move |result| {
        let _ = update_proxy.send_event(UserEvent::UpdateChecked { result, asked: false });
    });

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        let quit = match event {
            Event::NewEvents(StartCause::Init) => {
                if let Err(e) = ui.build_tray() {
                    tracing::error!(error = %e, "failed to create tray icon");
                    std::process::exit(1);
                }
                match Popover::new(target, popover_proxy.clone(), UserEvent::Popover) {
                    Ok(p) => ui.popover = Some(p),
                    Err(e) => tracing::error!(error = %e, "failed to create the popover"),
                }
                false
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(false), .. } => {
                ui.on_blur(window_id);
                false
            }
            Event::UserEvent(UserEvent::State(snap)) => {
                ui.apply(*snap);
                false
            }
            Event::UserEvent(UserEvent::Tray(event)) => {
                ui.on_tray(event);
                false
            }
            Event::UserEvent(UserEvent::Popover(action)) => ui.on_action(action),
            Event::UserEvent(UserEvent::Rejected(message)) => {
                ui.on_rejected(message);
                false
            }
            Event::UserEvent(UserEvent::History(payload)) => {
                ui.push("history", &payload);
                false
            }
            Event::UserEvent(UserEvent::UpdateChecked { result, asked }) => {
                ui.update.apply_check(result, asked);
                ui.push_view();
                false
            }
            Event::UserEvent(UserEvent::UpdateInstalled(result)) => {
                ui.update.installing = false;
                match result {
                    Ok(()) => ui.update.restart_needed = true,
                    Err(e) => ui.update.error = Some(e),
                }
                ui.push_view();
                false
            }
            Event::UserEvent(UserEvent::ServiceUpdated(result)) => {
                if let Err(e) = result {
                    ui.on_rejected(e);
                }
                ui.push("serviceUpdated", &());
                ui.send(Cmd::Refresh);
                false
            }
            Event::UserEvent(UserEvent::Apps(apps)) => {
                ui.push("apps", &apps);
                false
            }
            Event::UserEvent(UserEvent::Routine(draft)) => {
                ui.push("routine", &draft);
                false
            }
            Event::UserEvent(UserEvent::Saved) => {
                ui.push("saved", &());
                false
            }
            _ => false,
        };
        if quit {
            *control_flow = ControlFlow::Exit;
        }
    });
}

/// What the previous snapshot said about the session, so a completion can be
/// told apart from a stop the user asked for.
#[derive(Debug, Clone)]
struct LastSession {
    id: uuid::Uuid,
    profile: String,
    duration: Duration,
    remaining: Duration,
}

struct Ui {
    cmd_tx: mpsc::Sender<Cmd>,
    /// For work the UI starts on its own threads (update checks, installs).
    proxy: Option<EventLoopProxy<UserEvent>>,
    update: updates::UpdateView,
    tray: Option<TrayIcon>,
    popover: Option<Popover>,
    /// False until the first snapshot arrives, so the popover can say
    /// "connecting" rather than "the service is off".
    connected: bool,
    daemon_ok: bool,
    session: Option<Session>,
    hard: Option<HardModeInfo>,
    modes: Vec<ModeSummary>,
    next_scheduled: Option<(Option<String>, Option<DateTime<Utc>>)>,
    general: Option<crate::config::General>,
    used_24h: Option<Duration>,
    /// The last refusal, shown inside the popover while it is open.
    error: Option<String>,
    error_id: u64,
    mark: Mark,
    last_session: Option<LastSession>,
    /// False until the first snapshot has been seen; see [`Ui::announce`].
    primed: bool,
    /// Built once the app is running: the notification center wants a live
    /// NSApplication before it will hand out permission prompts.
    notifier: Option<Notifier>,
}

impl Ui {
    fn new(cmd_tx: mpsc::Sender<Cmd>) -> Self {
        Self {
            cmd_tx,
            proxy: None,
            update: updates::UpdateView::new(),
            tray: None,
            popover: None,
            connected: false,
            daemon_ok: false,
            session: None,
            hard: None,
            modes: Vec::new(),
            next_scheduled: None,
            general: None,
            used_24h: None,
            error: None,
            error_id: 0,
            mark: Mark::Idle,
            last_session: None,
            primed: false,
            notifier: None,
        }
    }

    fn build_tray(&mut self) -> Result<()> {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            let tx = self.cmd_tx.clone();
            self.notifier = Some(Notifier::new(mtm, move |action| {
                let cmd = match action {
                    notify::Action::Extend(by) => Cmd::Extend { by },
                    notify::Action::Stop => Cmd::Stop,
                };
                let _ = tx.send(cmd);
            }));
        }

        // No NSMenu on the status item: from macOS 27 the system opens an
        // attached menu on any click itself, before the app sees the click.
        // Everything the old menu held lives in the popover now.
        let tray = TrayIconBuilder::new()
            .with_icon(icon::render(Mark::Idle))
            .with_icon_as_template(true)
            .with_tooltip("monk")
            .build()
            .map_err(|e| Error::Other(e.to_string()))?;
        self.tray = Some(tray);
        Ok(())
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    fn apply(&mut self, snap: Snapshot) {
        self.connected = true;
        if let Some(general) = &snap.general {
            self.general = Some(general.clone());
        }
        if let Some(modes) = &snap.modes {
            self.modes = modes.clone();
        }
        if snap.next_scheduled.is_some() {
            self.next_scheduled = snap.next_scheduled.clone();
        }
        if snap.used_24h.is_some() {
            self.used_24h = snap.used_24h;
        }
        self.announce(&snap);
        self.daemon_ok = snap.daemon_ok;
        self.session = snap.session;
        self.hard = snap.hard;
        self.render_tray();
        self.push_view();
    }

    fn on_tray(&mut self, event: TrayIconEvent) {
        if let TrayIconEvent::Click {
            button: MouseButton::Left | MouseButton::Right,
            button_state: MouseButtonState::Down,
            rect,
            ..
        } = event
        {
            if let Some(p) = &mut self.popover {
                p.toggle(rect);
                if p.is_visible() {
                    self.send(Cmd::Refresh);
                }
            }
        }
    }

    fn on_blur(&mut self, window: tao::window::WindowId) {
        if let Some(p) = &mut self.popover {
            if p.id() == window {
                p.hide();
            }
        }
    }

    /// Returns `true` when the app should quit.
    fn on_action(&mut self, action: Action) -> bool {
        match action {
            Action::Ready => {
                let strings = popover_strings();
                let brands = brand_catalog();
                if let Some(p) = &mut self.popover {
                    p.on_ready(&strings, &brands);
                }
                self.push_view();
            }
            Action::SetLocale { locale } => {
                crate::i18n::set(&locale);
                let strings = popover_strings();
                if let Some(p) = &mut self.popover {
                    p.set_strings(&strings);
                }
                self.send(Cmd::SetLocale { locale: crate::i18n::current() });
            }
            Action::LoadApps => self.send(Cmd::LoadApps),
            Action::LoadHistory { key, since_ms, until_ms } => {
                match (
                    DateTime::from_timestamp_millis(since_ms),
                    DateTime::from_timestamp_millis(until_ms),
                ) {
                    (Some(since), Some(until)) => self.send(Cmd::History { key, since, until }),
                    _ => tracing::warn!(since_ms, until_ms, "popover: bad history window"),
                }
            }
            Action::Copy { text } => copy_to_clipboard(&text),
            Action::CheckUpdate => {
                if !self.update.checking {
                    self.update.checking = true;
                    self.update.error = None;
                    self.update.up_to_date = false;
                    self.push_view();
                    if let Some(proxy) = self.proxy.clone() {
                        updates::check_now(move |result| {
                            let _ =
                                proxy.send_event(UserEvent::UpdateChecked { result, asked: true });
                        });
                    }
                }
            }
            Action::InstallUpdate => {
                if !self.update.installing && self.update.newer {
                    self.update.installing = true;
                    self.update.error = None;
                    self.push_view();
                    if let Some(proxy) = self.proxy.clone() {
                        updates::install(move |result| {
                            let _ = proxy.send_event(UserEvent::UpdateInstalled(result));
                        });
                    }
                }
            }
            Action::OpenReleaseNotes => {
                let url = self.update.notes_url.clone().unwrap_or_else(updates::releases_url);
                updates::open_url(&url);
            }
            Action::RelaunchApp => {
                updates::relaunch();
                return true;
            }
            Action::UpdateService => {
                if let Some(proxy) = self.proxy.clone() {
                    std::thread::spawn(move || {
                        let result = crate::platform::elevate_install_service()
                            .map(|_| ())
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::ServiceUpdated(result));
                    });
                }
            }
            Action::LoadRoutine { name } => self.send(Cmd::LoadRoutine { name }),
            Action::SaveRoutine { original, draft } => {
                self.send(Cmd::SaveRoutine { original, draft: Box::new(draft) })
            }
            Action::DeleteRoutine { name } => self.send(Cmd::DeleteRoutine { name }),
            Action::Resize { height } => {
                if let Some(p) = &mut self.popover {
                    p.resize(height);
                }
            }
            Action::Close => self.hide_popover(),
            Action::Start { profile, secs, hard } => {
                self.send(Cmd::Start { profile, duration: Duration::from_secs(secs), hard })
            }
            Action::Extend { secs } => self.send(Cmd::Extend { by: Duration::from_secs(secs) }),
            Action::Stop => self.send(Cmd::Stop),
            Action::EmergencyExit => {
                self.hide_popover();
                open_tui(Some("panic"));
            }
            // A user-level `monk daemon start` cannot touch /etc/hosts or the
            // root-owned socket; on macOS the fix is the elevated install,
            // which is idempotent and (re)loads the job.
            Action::StartDaemon => {
                self.on_action(Action::UpdateService);
            }
            Action::OpenTui => {
                self.hide_popover();
                open_tui(None);
            }
            Action::SetDefault { profile } => self.send(Cmd::SetDefault { profile }),
            Action::SetDuration { secs } => {
                self.send(Cmd::SetDuration { duration: Duration::from_secs(secs) })
            }
            Action::ToggleLogin => {
                self.toggle_login();
                self.push_view();
            }
            Action::Quit => return true,
        }
        false
    }

    fn on_rejected(&mut self, message: String) {
        if self.popover.as_ref().is_some_and(Popover::is_visible) {
            self.error = Some(message);
            self.error_id += 1;
            self.push_view();
            self.error = None;
        } else {
            notify::scripted(&crate::i18n::t!("menubar.action_failed"), &message);
        }
    }

    fn push(&self, method: &str, value: &impl serde::Serialize) {
        if let Some(p) = &self.popover {
            p.push(method, value);
        }
    }

    fn hide_popover(&mut self) {
        if let Some(p) = &mut self.popover {
            p.hide();
        }
    }

    fn toggle_login(&mut self) {
        let result =
            if agent::installed() { agent::uninstall() } else { agent::install().map(|_| ()) };
        if let Err(e) = result {
            tracing::error!(error = %e, "toggling login item failed");
        }
    }

    /// The daemon has no notifier of its own, so the menu bar app is where a
    /// finished session gets announced. A session the user stopped by hand
    /// stays silent — they were already looking at the screen.
    fn announce(&mut self, snap: &Snapshot) {
        /// A session whose last countdown was inside this window ran out on
        /// its own; anything longer was a stop the user asked for, and they
        /// were already looking at the screen.
        const COMPLETION_SLACK: Duration = Duration::from_secs(5);
        /// The one warning before the end, so a session never just stops.
        const ENDGAME: Duration = Duration::from_secs(5 * 60);

        // A snapshot that never reached the daemon says nothing about the
        // session — remembering its emptiness would turn every blip into a
        // "session ended" followed by a "session started".
        if !snap.daemon_ok {
            return;
        }
        let prev = self.last_session.take();
        if let Some(s) = &snap.session {
            self.last_session = Some(LastSession {
                id: s.id,
                profile: s.profile.clone(),
                duration: s.duration,
                remaining: s.remaining(),
            });
        }
        // The first snapshot that reaches the daemon describes a world the
        // app was not watching; announcing it would fire on every login.
        if !std::mem::replace(&mut self.primed, true) {
            return;
        }

        match (prev, &snap.session) {
            // A start the user may not have made themselves — the scheduler
            // fires sessions too.
            (prev, Some(now)) if prev.as_ref().is_none_or(|p| p.id != now.id) => {
                let d = fmt_duration(now.duration);
                let p = now.profile.clone();
                let title = crate::i18n::t!("menubar.notify_start_title");
                let body = crate::i18n::t!("menubar.notify_start_body", profile = p, duration = d);
                self.post(&title, &body, session_kind(snap));
            }
            (Some(prev), Some(now)) => {
                let left = now.remaining();
                if prev.remaining > ENDGAME && left <= ENDGAME {
                    let d = fmt_remaining(left);
                    let p = now.profile.clone();
                    let title = crate::i18n::t!("menubar.notify_endgame_title");
                    let body =
                        crate::i18n::t!("menubar.notify_endgame_body", profile = p, duration = d);
                    self.post(&title, &body, session_kind(snap));
                }
            }
            (Some(prev), None) if prev.remaining <= COMPLETION_SLACK => {
                let d = fmt_duration(prev.duration);
                let p = prev.profile;
                let title = crate::i18n::t!("menubar.notify_done_title");
                let body = crate::i18n::t!("menubar.notify_done_body", profile = p, duration = d);
                self.post(&title, &body, Kind::Plain);
            }
            _ => {}
        }
    }

    /// Buttons only make sense while there is a session to act on, so the
    /// caller picks the kind; outside the app bundle both kinds degrade to a
    /// plain scripted notification.
    fn post(&self, title: &str, body: &str, kind: Kind) {
        match &self.notifier {
            Some(notifier) => notifier.post(title, body, kind),
            None => notify::scripted(title, body),
        }
    }

    /// The countdown beside the icon, and the icon's state mark. The title is
    /// always written, empty string included: on macOS `set_title(None)` is a
    /// no-op, so skipping it would leave the last countdown frozen there.
    fn render_tray(&mut self) {
        let title = self.session.as_ref().map(|s| fmt_remaining(s.remaining())).unwrap_or_default();
        let mark = match (self.session.is_some(), self.hard.is_some()) {
            (true, true) => Mark::Hard,
            (true, false) => Mark::Active,
            _ => Mark::Idle,
        };
        if let Some(tray) = &mut self.tray {
            tray.set_title(Some(&title));
            if mark != self.mark {
                if let Err(e) = tray.set_icon_with_as_template(Some(icon::render(mark)), true) {
                    tracing::warn!(error = %e, "could not swap the status icon");
                } else {
                    self.mark = mark;
                }
            }
        }
    }

    fn push_view(&mut self) {
        let view = self.view();
        if let Some(p) = &mut self.popover {
            p.render(&view);
        }
    }

    fn view(&self) -> View {
        let color_of =
            |name: &str| self.modes.iter().find(|m| m.name == name).and_then(|m| m.color.clone());
        let now = Utc::now();
        let session = self.session.as_ref().map(|s| {
            let left = chrono::Duration::from_std(s.remaining()).unwrap_or_default();
            SessionView {
                profile: s.profile.clone(),
                color: color_of(&s.profile),
                started_ms: s.started_at.timestamp_millis(),
                ends_ms: (now + left).timestamp_millis(),
                duration_secs: s.duration.as_secs(),
                hard: s.hard_mode || self.hard.is_some(),
                paused: s.state == SessionState::Paused,
                panic_releases_ms: self
                    .hard
                    .as_ref()
                    .and_then(|h| h.panic_releases_at)
                    .map(|t| t.timestamp_millis()),
            }
        });
        let routines = self
            .modes
            .iter()
            .map(|m| RoutineView {
                name: m.name.clone(),
                color: m.color.clone(),
                sites: m.blocked_sites + m.blocked_groups,
                apps: m.blocked_apps,
                is_default: m.is_default,
                scheduled: m.has_schedule,
                cooldown_secs: m.stats.cooldown_remaining.map(|d| d.as_secs()).filter(|s| *s > 0),
            })
            .collect();
        let next = match &self.next_scheduled {
            Some((Some(profile), Some(at))) => {
                Some(NextView { profile: profile.clone(), at_ms: at.timestamp_millis() })
            }
            _ => None,
        };
        View {
            connected: self.connected,
            daemon_ok: self.daemon_ok,
            session,
            routines,
            default_profile: quick_start_profile(&self.modes),
            default_duration_secs: self
                .general
                .as_ref()
                .map_or(FALLBACK_DURATION, |g| g.default_duration)
                .as_secs(),
            panic_delay_secs: self.general.as_ref().map_or(0, |g| g.panic_delay.as_secs()),
            next,
            used_24h_secs: self.used_24h.map(|d| d.as_secs()),
            login: agent::installed(),
            error: self.error.clone(),
            error_id: self.error_id,
            locale: crate::i18n::current(),
            update: self.update.clone(),
        }
    }
}

/// Puts `text` on the general pasteboard through `pbcopy`, which needs no
/// AppKit glue and no unsafe.
fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let child = std::process::Command::new("/usr/bin/pbcopy")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
        Err(e) => tracing::warn!(error = %e, "could not copy to the clipboard"),
    }
}

/// Every brand monk knows, for the editor's picker.
fn brand_catalog() -> Vec<BrandView> {
    match crate::brands::all_brands() {
        Ok(brands) => brands
            .into_iter()
            .map(|b| BrandView {
                apps: b.current_platform_apps().to_vec(),
                domains: b.domains.clone(),
                id: b.qualified(),
                name: b.name,
                icon: b.icon,
                category: b.category,
                aliases: b.aliases,
            })
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "popover: brand catalog");
            Vec::new()
        }
    }
}

/// The popover's words, in the current locale, plus the locale itself so the
/// page formats clock times the way the rest of monk does.
fn popover_strings() -> serde_json::Value {
    let mut map: serde_json::Map<String, serde_json::Value> = crate::i18n::section("popover.")
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    map.insert("__locale".into(), serde_json::Value::String(crate::i18n::current()));
    serde_json::Value::Object(map)
}

/// Which buttons a session notification should carry. Hard mode refuses
/// every stop, so offering one would be a button that only ever fails.
fn session_kind(snap: &Snapshot) -> Kind {
    if snap.hard.is_some() {
        Kind::HardSession
    } else {
        Kind::Session
    }
}

/// Hands the user the full TUI. There is no window to fall back on, so a
/// terminal is the only place the rest of monk lives. `screen` names the
/// screen the TUI opens on, e.g. `panic` for the emergency exit.
fn open_tui(screen: Option<&str>) {
    let Ok(exe) = std::env::current_exe() else {
        tracing::warn!("cannot resolve the monk binary path");
        return;
    };
    let script = tui_script(&exe.to_string_lossy(), screen);
    let spawned = std::process::Command::new("osascript")
        .args(["-e", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not open Terminal");
    }
}

/// AppleScript that opens Terminal on `monk tui`. The binary path is quoted
/// for the shell first and the whole command for AppleScript second, so a
/// path with spaces or quotes survives both.
fn tui_script(exe: &str, screen: Option<&str>) -> String {
    let shell_quoted = format!("'{}'", exe.replace('\'', r"'\''"));
    let env = screen.map(|s| format!("MONK_TUI_START={s} ")).unwrap_or_default();
    let command = format!("{env}{shell_quoted} tui");
    let escaped = command.replace('\\', r"\\").replace('"', "\\\"");
    format!("tell application \"Terminal\"\nactivate\ndo script \"{escaped}\"\nend tell")
}

/// The routine the one-click start fires: the starred one, or the only one
/// there is. With several and no star it stays empty rather than guess.
fn quick_start_profile(modes: &[ModeSummary]) -> Option<String> {
    modes
        .iter()
        .find(|m| m.is_default)
        .or(if modes.len() == 1 { modes.first() } else { None })
        .map(|m| m.name.clone())
}

/// `UpdateGeneral` replaces the whole `general` section, so the current one
/// is read back first and only the field being changed is touched.
fn edit_general(
    rt: &tokio::runtime::Runtime,
    proxy: &EventLoopProxy<UserEvent>,
    edit: impl FnOnce(&mut crate::config::General),
) -> Option<Request> {
    match rt.block_on(ipc::send(&Request::GetGeneral)) {
        Ok(Response::General(mut general)) => {
            edit(&mut general);
            Some(Request::UpdateGeneral { general })
        }
        Ok(Response::Error { message }) => {
            reject(proxy, message);
            None
        }
        Ok(_) => None,
        Err(e) => {
            reject(proxy, e.to_string());
            None
        }
    }
}

/// Sends a request whose only good answer is `Ok`, turning anything else
/// into the message the user should read.
fn send_ok(rt: &tokio::runtime::Runtime, req: &Request) -> std::result::Result<(), String> {
    match rt.block_on(ipc::send(req)) {
        Ok(Response::Ok) => Ok(()),
        Ok(Response::Error { message }) => Err(ipc::explain_rejection(message).to_string()),
        Ok(Response::HardModeActive(info)) => {
            let left = fmt_duration(info.remaining);
            Err(crate::i18n::t!("menubar.hard_denied", remaining = left).into())
        }
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn fetch_profile(
    rt: &tokio::runtime::Runtime,
    name: &str,
) -> std::result::Result<crate::config::Profile, String> {
    match rt.block_on(ipc::send(&Request::ModeDetail { name: name.to_string(), days: 1 })) {
        Ok(Response::ModeDetailData(detail)) => Ok(detail.profile),
        Ok(Response::Error { message }) => Err(ipc::explain_rejection(message).to_string()),
        Ok(_) => Err(crate::i18n::t!("menubar.action_failed").into()),
        Err(e) => Err(e.to_string()),
    }
}

fn load_routine(
    rt: &tokio::runtime::Runtime,
    name: &str,
) -> std::result::Result<RoutineDraft, String> {
    let p = fetch_profile(rt, name)?;
    Ok(RoutineDraft {
        name: name.to_string(),
        color: p.color,
        brands: p.brands,
        sites: p.sites,
        apps: p.apps,
        schedule: p.schedule.map(|s| ScheduleDraft {
            enabled: s.enabled,
            days: s.days,
            start: s.start,
            end: s.end,
        }),
        other_groups: p.site_groups.len(),
    })
}

/// Writes the editor's fields over the stored profile, so what the editor
/// does not show survives. A new name is saved first and the old one
/// removed after, so a failure in between leaves a copy rather than nothing.
fn save_routine(
    rt: &tokio::runtime::Runtime,
    original: Option<String>,
    draft: RoutineDraft,
) -> std::result::Result<(), String> {
    let name = draft.name.trim().to_string();
    let renamed = original.as_deref() != Some(name.as_str());
    if renamed && !name.is_empty() && fetch_profile(rt, &name).is_ok() {
        return Err(crate::i18n::t!("popover.err_taken", name = name).into());
    }
    let stored = match &original {
        Some(old) => fetch_profile(rt, old)?,
        None => crate::config::Profile::default(),
    };
    let (name, profile) = apply_draft(stored, draft)?;
    send_ok(rt, &Request::SaveMode { name: name.clone(), profile: Box::new(profile) })?;
    if let Some(old) = original.filter(|old| *old != name) {
        let was_default = matches!(
            rt.block_on(ipc::send(&Request::GetGeneral)),
            Ok(Response::General(ref g)) if g.default_profile == old
        );
        send_ok(rt, &Request::DeleteMode { name: old })?;
        if was_default {
            if let Ok(Response::General(mut g)) = rt.block_on(ipc::send(&Request::GetGeneral)) {
                g.default_profile = name.clone();
                send_ok(rt, &Request::UpdateGeneral { general: g })?;
            }
        }
    }
    // The first routine someone makes becomes the one quick start uses.
    if let Ok(Response::General(mut g)) = rt.block_on(ipc::send(&Request::GetGeneral)) {
        if g.default_profile.is_empty() || fetch_profile(rt, &g.default_profile).is_err() {
            g.default_profile = name;
            send_ok(rt, &Request::UpdateGeneral { general: g })?;
        }
    }
    Ok(())
}

/// Lays the editor's fields over `profile`. Sites are cleaned up and
/// de-duplicated; a schedule switched off with no days is simply dropped.
fn apply_draft(
    mut profile: crate::config::Profile,
    draft: RoutineDraft,
) -> std::result::Result<(String, crate::config::Profile), String> {
    let name = draft.name.trim().to_string();
    if name.is_empty() {
        return Err(crate::i18n::t!("popover.err_name").into());
    }
    let mut sites = Vec::new();
    for raw in &draft.sites {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let bare = ["https://", "http://"]
            .iter()
            .find(|p| lower.starts_with(*p))
            .map_or(trimmed, |p| &trimmed[p.len()..]);
        match crate::sites::sanitize_host(bare) {
            Some(host) if !sites.contains(&host) => sites.push(host),
            Some(_) => {}
            None => return Err(crate::i18n::t!("popover.err_site", site = raw.clone()).into()),
        }
    }
    let mut brands = Vec::new();
    for b in draft.brands {
        if !brands.contains(&b) {
            brands.push(b);
        }
    }
    let mut apps = Vec::new();
    for a in draft.apps {
        if !apps.contains(&a) {
            apps.push(a);
        }
    }
    if sites.is_empty() && brands.is_empty() && apps.is_empty() && profile.site_groups.is_empty() {
        return Err(crate::i18n::t!("popover.err_empty").into());
    }
    profile.sites = sites;
    profile.brands = brands;
    profile.apps = apps;
    profile.color = draft.color.filter(|c| !c.is_empty());
    profile.schedule = match draft.schedule {
        Some(s) if s.enabled || !s.days.is_empty() => {
            if s.enabled && s.days.is_empty() {
                return Err(crate::i18n::t!("popover.err_days").into());
            }
            let tz = profile.schedule.as_ref().map_or_else(|| "local".into(), |old| old.tz.clone());
            let schedule = crate::config::Schedule {
                enabled: s.enabled,
                days: s.days,
                start: s.start,
                end: s.end,
                tz,
            };
            if schedule.validate().is_err() {
                return Err(crate::i18n::t!("popover.err_times").into());
            }
            Some(schedule)
        }
        _ => None,
    };
    Ok((name, profile))
}

/// Apps installed on this Mac, from monk's cache, scanning when it is stale.
fn installed_apps() -> Vec<AppView> {
    match crate::apps::load_or_scan(false) {
        Ok(cache) => cache.apps.into_iter().map(|a| AppView { id: a.id, label: a.label }).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "popover: installed apps");
            Vec::new()
        }
    }
}

/// A refused click is shown where it was made: inside the popover while it
/// is open, in Notification Center otherwise. Never only in the log.
fn reject(proxy: &EventLoopProxy<UserEvent>, message: String) {
    tracing::warn!(%message, "menu bar action rejected");
    // A late reply is not a refusal: the service usually finished the job.
    let message = if message.contains("daemon read timeout") {
        crate::i18n::t!("popover.err_slow").to_string()
    } else {
        message
    };
    if proxy.send_event(UserEvent::Rejected(message.clone())).is_err() {
        notify::scripted(&crate::i18n::t!("menubar.action_failed"), &message);
    }
}

fn worker(rx: mpsc::Receiver<Cmd>, proxy: EventLoopProxy<UserEvent>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %e, "menubar worker: tokio runtime");
            return;
        }
    };
    // `Instant` is anchored at boot on macOS and subtracting past it panics;
    // a login item can start with seconds of uptime. `None` also states the
    // thing directly: no full refresh has happened yet.
    let mut last_full: Option<Instant> = None;
    let mut slow_polls = 0u32;
    loop {
        let mut force_full = false;
        let request = match rx.recv_timeout(POLL_INTERVAL) {
            Ok(Cmd::Start { profile, duration, hard }) => {
                Some(Request::Start { profile, duration, hard_mode: hard, reason: None })
            }
            Ok(Cmd::Extend { by }) => Some(Request::Extend { by }),
            Ok(Cmd::SetDefault { profile }) => {
                edit_general(&rt, &proxy, |g| g.default_profile = profile)
            }
            Ok(Cmd::SetDuration { duration }) => {
                edit_general(&rt, &proxy, |g| g.default_duration = duration)
            }
            Ok(Cmd::SetLocale { locale }) => edit_general(&rt, &proxy, |g| g.locale = Some(locale)),
            Ok(Cmd::History { key, since, until }) => {
                let payload = match rt.block_on(ipc::send(&Request::History { since, until })) {
                    Ok(Response::History { sessions }) => {
                        serde_json::json!({ "key": key, "sessions": sessions })
                    }
                    // A service from before this request knows nothing of
                    // it: it parses the request as `Unknown`, or fails to.
                    Ok(Response::Error { message })
                        if message.contains("unknown request kind")
                            || message.contains("unknown variant")
                            || message.contains("bad envelope") =>
                    {
                        serde_json::json!({ "key": key, "outdated": true })
                    }
                    Ok(Response::Error { message }) => {
                        serde_json::json!({ "key": key, "error": ipc::explain_rejection(message).to_string() })
                    }
                    Ok(_) => serde_json::json!({ "key": key, "outdated": true }),
                    Err(e) => serde_json::json!({ "key": key, "error": e.to_string() }),
                };
                let _ = proxy.send_event(UserEvent::History(payload));
                None
            }
            Ok(Cmd::LoadApps) => {
                let apps = installed_apps();
                let _ = proxy.send_event(UserEvent::Apps(apps));
                None
            }
            Ok(Cmd::LoadRoutine { name }) => {
                match load_routine(&rt, &name) {
                    Ok(draft) => {
                        let _ = proxy.send_event(UserEvent::Routine(Box::new(draft)));
                    }
                    Err(message) => reject(&proxy, message),
                }
                None
            }
            Ok(Cmd::SaveRoutine { original, draft }) => {
                match save_routine(&rt, original, *draft) {
                    Ok(()) => {
                        let _ = proxy.send_event(UserEvent::Saved);
                    }
                    Err(message) => reject(&proxy, message),
                }
                force_full = true;
                None
            }
            Ok(Cmd::DeleteRoutine { name }) => {
                match send_ok(&rt, &Request::DeleteMode { name }) {
                    Ok(()) => {
                        let _ = proxy.send_event(UserEvent::Saved);
                    }
                    Err(message) => reject(&proxy, message),
                }
                force_full = true;
                None
            }
            Ok(Cmd::Stop) => Some(Request::Stop { id: None }),
            Ok(Cmd::Refresh) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if let Some(req) = request {
            match rt.block_on(ipc::send(&req)) {
                Ok(Response::Error { message }) => {
                    reject(&proxy, ipc::explain_rejection(message).to_string())
                }
                Ok(Response::HardModeActive(info)) => {
                    let left = fmt_duration(info.remaining);
                    reject(&proxy, crate::i18n::t!("menubar.hard_denied", remaining = left).into());
                }
                Err(e) => reject(&proxy, e.to_string()),
                Ok(_) => {}
            }
            force_full = true;
        }

        let full = force_full || last_full.is_none_or(|at| at.elapsed() >= FULL_REFRESH);
        let snap = match rt.block_on(fetch(full)) {
            Poll::State(snap) => {
                slow_polls = 0;
                *snap
            }
            // A busy service is not a stopped one: keep showing what we last
            // knew, and only call it down when it stays silent.
            Poll::Slow if slow_polls + 1 < SLOW_POLLS_BEFORE_DOWN => {
                slow_polls += 1;
                continue;
            }
            Poll::Slow => Snapshot::down(),
        };
        if full && snap.daemon_ok {
            last_full = Some(Instant::now());
        }
        if proxy.send_event(UserEvent::State(Box::new(snap))).is_err() {
            return;
        }
    }
}

/// How many status polls in a row may time out before the popover says the
/// service is off. At the 2 s poll interval plus a 3 s timeout that is about
/// fifteen seconds of silence.
const SLOW_POLLS_BEFORE_DOWN: u32 = 3;

enum Poll {
    State(Box<Snapshot>),
    /// The service is there but did not answer in time.
    Slow,
}

impl Snapshot {
    fn down() -> Self {
        Snapshot {
            daemon_ok: false,
            session: None,
            hard: None,
            modes: None,
            next_scheduled: None,
            general: None,
            used_24h: None,
        }
    }
}

async fn fetch(full: bool) -> Poll {
    let mut snap = Snapshot::down();
    match ipc::send(&Request::Status).await {
        Ok(Response::Status { active, hard_mode, .. }) => {
            snap.daemon_ok = true;
            snap.session = active.map(|s| *s);
            snap.hard = hard_mode.map(|h| *h);
        }
        Err(crate::Error::Ipc(message)) if message.contains("timeout") => return Poll::Slow,
        Ok(_) | Err(_) => return Poll::State(Box::new(snap)),
    }
    if !full {
        return Poll::State(Box::new(snap));
    }
    if let Ok(Response::Modes { modes }) = ipc::send(&Request::ListModes).await {
        snap.used_24h = Some(modes.iter().fold(Duration::ZERO, |acc, m| acc + m.stats.used_24h));
        snap.modes = Some(modes);
    }
    if let Ok(Response::NextScheduled { profile, at }) = ipc::send(&Request::NextScheduled).await {
        snap.next_scheduled = Some((profile, at));
    }
    if let Ok(Response::General(general)) = ipc::send(&Request::GetGeneral).await {
        snap.general = Some(general);
    }
    Poll::State(Box::new(snap))
}

fn fmt_duration(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        if m > 0 {
            format!("{h}h{m:02}m")
        } else {
            format!("{h}h")
        }
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

/// Formats the countdown of a session that is still running. Rounds up, so
/// the last minute reads `1m` rather than `0m` and the last second reads
/// `1s` rather than `0s` — a running session never claims to have no time
/// left, and a finished one shows nothing at all.
fn fmt_remaining(d: Duration) -> String {
    let secs = d.as_secs().max(u64::from(d.subsec_nanos() > 0));
    if secs >= 60 {
        fmt_duration(Duration::from_secs(secs.div_ceil(60) * 60))
    } else {
        format!("{}s", secs.max(1))
    }
}

fn lock_path() -> Result<std::path::PathBuf> {
    // Per-user dir on purpose: in system mode data_dir() is root-owned and
    // the menu bar app runs as the logged-in user.
    Ok(crate::paths::user_cache_dir()?.join("menubar.lock"))
}

fn single_instance_lock() -> Result<fs_err::File> {
    use fs2::FileExt;
    use std::io::{Seek, Write};

    let mut file =
        fs_err::OpenOptions::new().create(true).truncate(false).write(true).open(lock_path()?)?;
    file.file()
        .try_lock_exclusive()
        .map_err(|_| Error::Other(crate::i18n::t!("menubar.already_running").to_string()))?;
    // The pid is what lets `monk menubar install` retire the instance that
    // is holding this lock; without it an upgrade would silently leave the
    // old binary running, since the new copy just exits on the lock.
    file.set_len(0)?;
    file.seek(std::io::SeekFrom::Start(0))?;
    write!(file, "{}", std::process::id())?;
    file.flush()?;
    Ok(file)
}

/// Pid of the running menu bar app, if any. The lock file carries it, and a
/// dead pid is filtered out with signal 0 so a stale file reads as "nothing
/// is running".
fn running_pid() -> Option<nix::unistd::Pid> {
    use fs2::FileExt;

    let path = lock_path().ok()?;
    let raw: i32 = fs_err::read_to_string(&path).ok()?.trim().parse().ok()?;
    if raw <= 1 || raw == std::process::id() as i32 {
        return None;
    }
    // The number alone proves nothing: pids are recycled, and a crashed app
    // leaves its own behind. The lock is the evidence — if it can be taken,
    // no menu bar app is running and that pid now belongs to a stranger we
    // must not signal.
    let file = fs_err::OpenOptions::new().write(true).open(&path).ok()?;
    if file.file().try_lock_exclusive().is_ok() {
        let _ = FileExt::unlock(file.file());
        return None;
    }
    let pid = nix::unistd::Pid::from_raw(raw);
    nix::sys::signal::kill(pid, None).ok()?;
    Some(pid)
}

/// Stops a menu bar app that is already running, whoever started it, and
/// waits for it to let go of the lock. Returns once no instance holds it.
pub(crate) fn stop_running() {
    use fs2::FileExt;

    let Some(pid) = running_pid() else { return };
    let Ok(path) = lock_path() else { return };
    if nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).is_err() {
        return;
    }
    // Give it a moment to drop the lock; the loop exits as soon as the lock
    // is free, so the common case costs one 50ms sleep at most.
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(50));
        let Ok(file) = fs_err::OpenOptions::new().write(true).open(&path) else { return };
        if file.file().try_lock_exclusive().is_ok() {
            let _ = FileExt::unlock(file.file());
            return;
        }
    }
    tracing::warn!("the running menu bar app did not exit; the new one may refuse to start");
}

/// The menu bar app belongs to a login session. Run as root it would write
/// its login item and its bundle into `/var/root`, register with launchd's
/// root GUI domain, and show nothing to anybody.
pub(crate) fn require_user_session() -> Result<()> {
    if nix::unistd::geteuid().is_root() {
        return Err(Error::Permission(crate::i18n::t!("menubar.needs_user").to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str) -> RoutineDraft {
        RoutineDraft {
            name: name.into(),
            color: Some("pink".into()),
            brands: vec!["global.instagram".into(), "global.instagram".into()],
            sites: vec!["https://www.Example.com/path".into(), "example.com".into()],
            apps: vec!["ru.keepcoder.Telegram".into()],
            schedule: None,
            other_groups: 0,
        }
    }

    #[test]
    fn draft_keeps_what_the_editor_does_not_show() {
        let stored = crate::config::Profile {
            site_groups: vec!["global.social".into()],
            allow: vec!["docs.example.com".into()],
            limits: crate::config::Limits {
                cooldown: Some(Duration::from_secs(600)),
                ..Default::default()
            },
            ..Default::default()
        };
        let (name, p) = apply_draft(stored, draft("  Deep work ")).unwrap();
        assert_eq!(name, "Deep work");
        assert_eq!(p.site_groups, vec!["global.social".to_string()]);
        assert_eq!(p.allow, vec!["docs.example.com".to_string()]);
        assert_eq!(p.limits.cooldown, Some(Duration::from_secs(600)));
        assert_eq!(p.brands, vec!["global.instagram".to_string()]);
        assert_eq!(p.apps, vec!["ru.keepcoder.Telegram".to_string()]);
        assert_eq!(p.color.as_deref(), Some("pink"));
        assert!(p.sites.iter().all(|s| s.contains("example.com")));
        assert_eq!(p.sites.len(), {
            let mut v = p.sites.clone();
            v.dedup();
            v.len()
        });
    }

    #[test]
    fn draft_refuses_empty_name_and_empty_block_list() {
        assert!(apply_draft(Default::default(), draft("   ")).is_err());
        let empty = RoutineDraft { brands: vec![], sites: vec![], apps: vec![], ..draft("x") };
        assert!(apply_draft(Default::default(), empty).is_err());
    }

    #[test]
    fn draft_schedule_rules() {
        let sched = |enabled: bool, days: Vec<crate::config::Weekday>, start: &str, end: &str| {
            Some(ScheduleDraft { enabled, days, start: start.into(), end: end.into() })
        };
        let off = RoutineDraft { schedule: sched(false, vec![], "09:00", "12:00"), ..draft("x") };
        assert!(apply_draft(Default::default(), off).unwrap().1.schedule.is_none());

        let no_days =
            RoutineDraft { schedule: sched(true, vec![], "09:00", "12:00"), ..draft("x") };
        assert!(apply_draft(Default::default(), no_days).is_err());

        let same = RoutineDraft {
            schedule: sched(true, vec![crate::config::Weekday::Mon], "09:00", "09:00"),
            ..draft("x")
        };
        assert!(apply_draft(Default::default(), same).is_err());

        let ok = RoutineDraft {
            schedule: sched(true, vec![crate::config::Weekday::Mon], "09:00", "12:00"),
            ..draft("x")
        };
        let s = apply_draft(Default::default(), ok).unwrap().1.schedule.unwrap();
        assert!(s.enabled);
        assert_eq!(s.tz, "local");
    }

    #[test]
    fn emergency_exit_opens_the_panic_screen() {
        let script = tui_script("/Applications/monk.app/Contents/MacOS/monk", Some("panic"));
        assert!(
            script.contains(
                "do script \"MONK_TUI_START=panic '/Applications/monk.app/Contents/MacOS/monk' tui\""
            ),
            "{script}"
        );
    }

    #[test]
    fn tui_script_survives_quotes_in_the_path() {
        let script = tui_script("/tmp/it's \"odd\"/monk", None);
        assert!(script.contains(r#"do script "'/tmp/it'\\''s \"odd\"/monk' tui""#), "{script}");
    }

    #[test]
    fn a_running_session_never_shows_zero() {
        assert_eq!(fmt_remaining(Duration::from_millis(400)), "1s");
        assert_eq!(fmt_remaining(Duration::from_secs(1)), "1s");
        assert_eq!(fmt_remaining(Duration::from_secs(59)), "59s");
    }

    #[test]
    fn the_countdown_rounds_minutes_up() {
        assert_eq!(fmt_remaining(Duration::from_secs(60)), "1m");
        assert_eq!(fmt_remaining(Duration::from_secs(61)), "2m");
        assert_eq!(fmt_remaining(Duration::from_secs(25 * 60)), "25m");
        assert_eq!(fmt_remaining(Duration::from_secs(90 * 60)), "1h30m");
    }
}
