//! The card that opens under the status item: a borderless, always-on-top
//! window carrying the system's popover material, with a transparent
//! WebView on top that draws the content.
//!
//! The page owns no state. Rust pushes a whole [`View`] after every daemon
//! poll, and the page sends back [`Action`]s through `window.ipc`. Strings
//! go over the same channel, once per load, so the locale files stay the one
//! source of every word the user reads.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tao::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::platform::macos::WindowBuilderExtMacOS;
use tao::window::{Window, WindowBuilder, WindowId};
use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState};
use wry::{Rect, WebView, WebViewBuilder};

use crate::{Error, Result};

const PAGE: &str = include_str!("popover.html");

/// Logical points, as the page lays itself out.
const WIDTH: f64 = 320.0;
const INITIAL_HEIGHT: f64 = 360.0;
const RADIUS: f64 = 14.0;
/// Height of the page layer. The window shows its top part and clips the
/// rest, so growing or shrinking the card never relayouts the page.
const PAGE_HEIGHT: f64 = 900.0;
/// How long the card takes to settle at a new height.
const RESIZE_DURATION: f64 = 0.28;
/// Heights arriving this close together come from content that animates
/// itself (a section unfolding); the window then just follows it.
const FOLLOW_WINDOW: Duration = Duration::from_millis(120);
const FOLLOW_DURATION: f64 = 0.08;
/// Gap between the bottom of the menu bar and the top of the card.
const GAP: f64 = 6.0;
/// Closest the card may come to a screen edge.
const MARGIN: f64 = 8.0;
/// A click on the status item while the card is open first takes focus
/// away from it, which hides it; the click itself arrives right after and
/// must not open it again.
const REOPEN_GUARD: Duration = Duration::from_millis(300);

/// What a click inside the card asks for.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Action {
    /// The page has loaded and wants its strings and the current state.
    Ready,
    /// The content changed height; the window follows.
    Resize {
        height: f64,
    },
    Close,
    Start {
        profile: String,
        secs: u64,
        hard: bool,
    },
    Extend {
        secs: u64,
    },
    Stop,
    EmergencyExit,
    StartDaemon,
    OpenTui,
    SetDefault {
        profile: String,
    },
    SetDuration {
        secs: u64,
    },
    SetLocale {
        locale: String,
    },
    /// Sessions in `[sinceMs, untilMs)`; answered with `history(key, ...)`.
    #[serde(rename_all = "camelCase")]
    LoadHistory {
        key: String,
        since_ms: i64,
        until_ms: i64,
    },
    /// Puts a command shown in a message on the clipboard.
    Copy {
        text: String,
    },
    CheckUpdate,
    InstallUpdate,
    OpenReleaseNotes,
    RelaunchApp,
    /// Reinstall the background service from this build (an old one cannot
    /// answer newer requests, such as the history).
    UpdateService,
    ToggleLogin,
    Quit,
    /// The editor needs the installed apps to offer.
    LoadApps,
    /// Opens a routine in the editor; the page gets it back as a draft.
    LoadRoutine {
        name: String,
    },
    SaveRoutine {
        original: Option<String>,
        draft: RoutineDraft,
    },
    DeleteRoutine {
        name: String,
    },
}

/// A routine as the popover's editor sees it: the few fields it edits.
/// Everything else on the profile (limits, hooks, allow-list, site groups)
/// is carried over untouched when it is saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineDraft {
    pub name: String,
    pub color: Option<String>,
    pub brands: Vec<String>,
    pub sites: Vec<String>,
    pub apps: Vec<String>,
    pub schedule: Option<ScheduleDraft>,
    /// Site groups the editor does not show, so the page can say they are
    /// there and will be kept.
    #[serde(default, skip_deserializing)]
    pub other_groups: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDraft {
    pub enabled: bool,
    pub days: Vec<crate::config::Weekday>,
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrandView {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub category: String,
    /// Other spellings the search should find, e.g. the Cyrillic name.
    pub aliases: Vec<String>,
    /// This Mac's app ids the brand already blocks, so the editor does not
    /// list them a second time on their own.
    pub apps: Vec<String>,
    /// Domains the brand already blocks, for the same reason.
    pub domains: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppView {
    pub id: String,
    pub label: String,
}

/// Everything the page draws. Times are Unix milliseconds so the page can
/// tick the countdown locally between polls.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub connected: bool,
    pub daemon_ok: bool,
    pub session: Option<SessionView>,
    pub routines: Vec<RoutineView>,
    pub default_profile: Option<String>,
    pub default_duration_secs: u64,
    pub panic_delay_secs: u64,
    pub next: Option<NextView>,
    pub used_24h_secs: Option<u64>,
    pub login: bool,
    pub error: Option<String>,
    /// Bumped with every refusal, so the same message twice still shows.
    pub error_id: u64,
    pub locale: String,
    pub update: super::updates::UpdateView,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub profile: String,
    pub color: Option<String>,
    pub started_ms: i64,
    pub ends_ms: i64,
    pub duration_secs: u64,
    pub hard: bool,
    pub paused: bool,
    pub panic_releases_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineView {
    pub name: String,
    pub color: Option<String>,
    pub sites: usize,
    pub apps: usize,
    pub is_default: bool,
    pub scheduled: bool,
    pub cooldown_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NextView {
    pub profile: String,
    pub at_ms: i64,
}

pub struct Popover {
    window: Window,
    webview: WebView,
    ready: bool,
    hidden_at: Option<Instant>,
    last_resize: Option<Instant>,
    /// The last view pushed, re-sent when the page (re)loads.
    view_json: String,
}

impl Popover {
    pub fn new<T: 'static>(
        target: &EventLoopWindowTarget<T>,
        proxy: EventLoopProxy<T>,
        wrap: fn(Action) -> T,
    ) -> Result<Self> {
        let window = WindowBuilder::new()
            .with_title("monk")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_visible(false)
            .with_focused(false)
            .with_always_on_top(true)
            .with_visible_on_all_workspaces(true)
            .with_has_shadow(true)
            .with_inner_size(LogicalSize::new(WIDTH, INITIAL_HEIGHT))
            .build(target)
            .map_err(|e| Error::Other(e.to_string()))?;

        window_vibrancy::apply_vibrancy(
            &window,
            NSVisualEffectMaterial::Popover,
            Some(NSVisualEffectState::Active),
            Some(RADIUS),
        )
        .map_err(|e| Error::Other(e.to_string()))?;

        // A child of the content view rather than the content view itself:
        // the material view sits under it, and the page draws nothing of its
        // own background.
        let webview = WebViewBuilder::new()
            .with_bounds(bounds(PAGE_HEIGHT))
            .with_html(PAGE)
            .with_transparent(true)
            .with_accept_first_mouse(true)
            .with_ipc_handler(move |req| match serde_json::from_str::<Action>(req.body()) {
                Ok(action) => {
                    let _ = proxy.send_event(wrap(action));
                }
                Err(e) => tracing::warn!(error = %e, body = req.body(), "popover: bad message"),
            })
            .build_as_child(&window)
            .map_err(|e| Error::Other(e.to_string()))?;

        Ok(Self {
            window,
            webview,
            ready: false,
            hidden_at: None,
            last_resize: None,
            view_json: "null".into(),
        })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    /// Opens the card under `anchor` (the status item, in physical screen
    /// coordinates), or closes it if it is open.
    pub fn toggle(&mut self, anchor: tray_icon::Rect) {
        if self.is_visible() {
            self.hide();
            return;
        }
        if self.hidden_at.is_some_and(|at| at.elapsed() < REOPEN_GUARD) {
            return;
        }
        self.place(anchor);
        self.window.set_visible(true);
        self.window.set_focus();
        let _ = self.webview.focus();
        // The page scrolls past this height instead of being cut off.
        self.eval(&format!(
            "window.monk && window.monk.limits({{ maxHeight: {} }})",
            self.max_height().floor()
        ));
        self.eval("window.monk && window.monk.opened()");
    }

    pub fn hide(&mut self) {
        if !self.is_visible() {
            return;
        }
        self.window.set_visible(false);
        self.hidden_at = Some(Instant::now());
        self.eval("window.monk && window.monk.closed()");
    }

    pub fn on_ready(&mut self, strings: &serde_json::Value, brands: &[BrandView]) {
        self.ready = true;
        self.push("catalog", &brands);
        self.set_strings(strings);
    }

    pub fn set_strings(&mut self, strings: &serde_json::Value) {
        self.eval(&format!("window.monk.strings({strings})"));
        self.eval(&format!("window.monk.render({})", self.view_json));
    }

    /// Hands the page one value through `window.monk.<method>`.
    pub fn push(&self, method: &str, value: &impl Serialize) {
        if !self.ready {
            return;
        }
        match serde_json::to_string(value) {
            Ok(json) => self.eval(&format!("window.monk.{method}({json})")),
            Err(e) => tracing::warn!(error = %e, method, "popover: value did not serialize"),
        }
    }

    pub fn render(&mut self, view: &View) {
        match serde_json::to_string(view) {
            Ok(json) => self.view_json = json,
            Err(e) => {
                tracing::warn!(error = %e, "popover: view did not serialize");
                return;
            }
        }
        if self.ready {
            self.eval(&format!("window.monk.render({})", self.view_json));
        }
    }

    /// The page is a fixed tall layer pinned to the top of the window; only
    /// the window's frame changes, animated by AppKit so the card eases to
    /// its new height with its top edge still.
    pub fn resize(&mut self, height: f64) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let height = height.clamp(120.0, self.max_height());
        let duration = if !self.is_visible() {
            0.0
        } else if self.last_resize.is_some_and(|at| at.elapsed() < FOLLOW_WINDOW) {
            FOLLOW_DURATION
        } else {
            RESIZE_DURATION
        };
        self.last_resize = Some(Instant::now());
        super::native::set_height(&self.window, height, duration);
    }

    /// The tallest the card may get on the screen it is on: most of the
    /// screen below the menu bar, and never past the page layer.
    fn max_height(&self) -> f64 {
        self.window
            .current_monitor()
            .map(|m| m.size().to_logical::<f64>(m.scale_factor()).height * 0.85)
            .unwrap_or(800.0)
            .min(PAGE_HEIGHT)
    }

    fn place(&mut self, anchor: tray_icon::Rect) {
        let (ax, ay) = (anchor.position.x, anchor.position.y);
        let (aw, ah) = (f64::from(anchor.size.width), f64::from(anchor.size.height));
        let centre = (ax + aw / 2.0, ay + ah / 2.0);
        let monitor = self
            .window
            .available_monitors()
            .find(|m| {
                let (p, s) = (m.position(), m.size());
                centre.0 >= f64::from(p.x)
                    && centre.0 < f64::from(p.x) + f64::from(s.width)
                    && centre.1 >= f64::from(p.y)
                    && centre.1 < f64::from(p.y) + f64::from(s.height)
            })
            .or_else(|| self.window.primary_monitor());
        let scale = monitor.as_ref().map(|m| m.scale_factor()).unwrap_or(2.0);
        let width = WIDTH * scale;
        let mut x = centre.0 - width / 2.0;
        if let Some(m) = &monitor {
            let left = f64::from(m.position().x) + MARGIN * scale;
            let right = f64::from(m.position().x) + f64::from(m.size().width) - MARGIN * scale;
            x = x.clamp(left, (right - width).max(left));
        }
        let y = ay + ah + GAP * scale;
        self.window.set_outer_position(PhysicalPosition::new(x, y));
    }

    fn eval(&self, js: &str) {
        if let Err(e) = self.webview.evaluate_script(js) {
            tracing::warn!(error = %e, "popover: script failed");
        }
    }
}

fn bounds(height: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(WIDTH, height).into(),
    }
}
