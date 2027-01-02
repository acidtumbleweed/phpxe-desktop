//! The windows: each one a native window filled by a webview showing the app's PHP, with `window.phpxe` (bridge.js)
//! for the page and a control channel for PHP (Desktop.php). Both arrive here as commands, run on the UI thread.
//!
//! This file is the same on every system: tao's windows and wry's webviews. What differs (the web view behind wry:
//! WebKitGTK on Linux, WebView2 on Windows; dialogs; views; shortcuts) is the `ui` module, `gtk.rs` or `win.rs`,
//! one interface implemented twice.

#[cfg_attr(target_os = "linux", path = "gtk.rs")]
#[cfg_attr(windows, path = "win.rs")]
mod ui;

use crate::manifest::{Manifest, Places};
use crate::server::Server;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowBuilderExtUnix;
#[cfg(windows)]
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Fullscreen, Icon, Window, WindowBuilder, WindowId};
use wry::NewWindowResponse;

const BRIDGE: &str = include_str!("../../assets/bridge.js");

pub type Reply = mpsc::Sender<std::result::Result<Value, String>>;

pub enum UserEvent {
    /// A new window's page has committed (or `SHOW_ANYWAY` passed): time to show it.
    Ready { window: WindowId },
    /// A page called window.phpxe.
    Ipc { window: WindowId, url: String, body: String },
    /// PHP (or a second start of the app) asked for something.
    Control { cmd: String, args: Value, reply: Reply },
    /// A page asked for a new window (window.open, target=_blank) on the app's address.
    NewWindow { url: String },
    Title { window: WindowId, title: String },
    Downloaded { path: Option<PathBuf>, ok: bool },
    /// `phpxe-desktop run`: files changed.
    Reload,
    /// The tray icon: "open" (a click or Open) or "quit".
    Tray(String),
    /// Something happened in a view (a tab) of the window labelled `label`: its bar page hears it as the event `name`.
    View { label: String, name: &'static str, data: Value },
    /// A key combination the window asked for (`shortcuts`) was pressed.
    Shortcut { window: WindowId, key: String },
    /// A view (or the window's own page, `view` = "") of the window labelled `label` wants something of its window
    /// that only the UI thread can do between commands (WebView2 raises these inside the view's own callbacks).
    #[cfg(windows)]
    ViewAsk { label: String, view: String, what: ViewAsk },
}

/// What a view asks of its window (`UserEvent::ViewAsk`).
#[cfg(windows)]
pub enum ViewAsk {
    /// An element of its page went full screen (or left it): the window goes with it and the bar hides.
    Fullscreen(bool),
    /// Its page closed itself (window.close).
    Close,
}

/// A message box's kind (`dialog.message`, `fatal`).
pub enum MsgKind {
    Info,
    Warning,
    Error,
}

/// A message box's buttons; OK or Yes = true.
pub enum Buttons {
    Ok,
    OkCancel,
    YesNo,
}

/// What a file dialog picks.
pub enum FileKind {
    Open,
    Folder,
    Save,
}

pub struct Config {
    pub manifest: Manifest,
    pub places: Places,
    pub server: Server,
    pub dev: bool,
    /// The path the first window opens.
    pub start: String,
    pub control: PathBuf,
    pub control_listener: crate::platform::ControlListener,
    /// Started at login: no window until asked (where there's a tray).
    pub background: bool,
    /// `--phpxe-profile=<name>`: a separate instance (its own WM class, web storage and icon).
    pub profile: Option<String>,
    /// The app's own file (none in `run`): `app.info` `file`.
    pub file: Option<PathBuf>,
    /// Called with the event loop's proxy before it starts (watchers).
    pub on_start: Option<Box<dyn FnOnce(EventLoopProxy<UserEvent>)>>,
}

struct Win {
    window: Window,
    /// The page (wry's view, with what the system's web view adds to it).
    webview: ui::Page,
    label: String,
    /// A desktop widget (`window.open` with `desktop`): never what "show the app" brings forward.
    desktop: bool,
    /// This window's secret, known only to its bridge (bridge.js, injected into its top frame). Every page message must
    /// carry it: WebKit hands the message handler to every frame, so a framed page from another site (an ad, a player)
    /// could otherwise post commands, and the message only says which window it came from, not which frame.
    key: String,
    /// Shows another site (`window.open` with `browser`): its title follows the page's.
    browser: bool,
    /// Not shown yet: it appears once its page has committed (`UserEvent::Ready`).
    waiting: bool,
    /// The key combinations the page asked to hear about (`shortcuts` at open, `window.setShortcuts` later).
    shortcuts: ui::Shortcuts,
    /// `window.focus` came before it was shown: it takes the focus when it appears.
    focus_when_shown: bool,
    /// normal | below | above, asked again when it's first shown.
    layer: String,
    /// When it was opened: shown by `SHOW_ANYWAY` even if its page never commits.
    opened_at: Instant,
    /// `window.open` with `bar`: the app's page is a bar at the top and these views (tabs: web pages of any site,
    /// `view.*`) fill the rest.
    views: Option<ui::Views>,
}

struct App {
    m: Manifest,
    /// The profile this run is (`--phpxe-profile`), if any.
    profile: Option<String>,
    /// The app's own file (none in `run`).
    file: Option<PathBuf>,
    /// The WM class of the windows: the id, or `<id>.<profile>` (the profile's own menu entry's StartupWMClass).
    class: String,
    /// `app.keepRunning`: the app's own choice over its manifest's keepRunning.
    keep_override: Option<bool>,
    /// Why the app is ending (said on stderr when it does).
    leaving: Option<&'static str>,
    places: Places,
    server: Server,
    dev: bool,
    origin: String,
    proxy: EventLoopProxy<UserEvent>,
    /// What every window's page shares (the web context: where the pages keep their data).
    ui: ui::Shared,
    windows: HashMap<WindowId, Win>,
    opened: u32,
    icon: Option<(Vec<u8>, u32, u32)>,
    /// Kept for the app's life: on X11 what's copied is served by its owner, so it must not be dropped.
    clipboard: Option<arboard::Clipboard>,
    /// The latest notifications' handles. Each holds the D-Bus connection that sent it, and GNOME Shell removes a
    /// window-owning app's notifications as soon as their sender's connection closes: dropped at once, they vanished.
    notifications: std::collections::VecDeque<notify_rust::NotificationHandle>,
    /// The tray icon, where the desktop shows one (background.tray).
    tray: Option<crate::tray::Tray>,
}

pub fn run(config: Config) -> ! {
    let mut builder = EventLoopBuilder::<UserEvent>::with_user_event();
    // What the desktop knows the windows by (Linux: WM_CLASS and the GTK application id; Windows: the application
    // user model id): the installed menu entry's id. A profile is its own entry (`<id>.<profile>`): a web site
    // wrapped as an app gets its own icon in the dock.
    let class = match &config.profile {
        Some(p) => format!("{}.{p}", config.manifest.id),
        None => config.manifest.id.clone(),
    };
    ui::prepare(&mut builder, &config.manifest, config.dev, config.profile.as_deref(), &class);
    let event_loop = builder.build();
    ui::started(&class);
    let proxy = event_loop.create_proxy();
    control_thread(config.control_listener, config.server.token.clone(), proxy.clone());
    if let Some(f) = config.on_start {
        f(proxy.clone());
    }
    // A profile's window icon is its own (icon.png in its folder, put there by the app) when it has one.
    let icon = config
        .profile
        .as_ref()
        .and_then(|p| load_png(&config.places.profile_dir(p).join("icon.png")))
        .or_else(|| config.manifest.window.icon.as_ref().and_then(|i| load_png(&config.places.app.join(i))));
    // Everything the pages keep (cookies, storage, caches) lives in one folder: the app's cache, or the profile's own
    // folder in its data, so a wrapped site's data goes with the site and can be measured or removed on its own.
    let store = match &config.profile {
        Some(p) => config.places.profile_dir(p).join("webview"),
        None => config.places.cache.join("webview"),
    };
    let mut app = App {
        origin: config.server.origin(),
        ui: ui::Shared::new(store, proxy.clone(), config.dev),
        profile: config.profile,
        file: config.file,
        class,
        m: config.manifest,
        places: config.places,
        server: config.server,
        dev: config.dev,
        proxy,
        windows: HashMap::new(),
        opened: 0,
        icon,
        clipboard: None,
        notifications: std::collections::VecDeque::new(),
        tray: None,
        keep_override: None,
        leaving: None,
    };
    let control = config.control;
    let background = config.background;
    let first = app.server.first_url(&config.start);
    let mut started = false;
    let mut last_check = Instant::now();
    let mut tray_wait: Option<Instant> = None;
    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(500));
        match event {
            Event::NewEvents(StartCause::Init) if !started => {
                started = true;
                if app.m.background.tray {
                    app.tray = crate::tray::Tray::new(&app.m.id, &app.m.name, app.icon.as_ref(), app.proxy.clone());
                }
                // The app's start hook (background.onStart): what it shows by itself, window or not.
                if let Some(path) = app.m.background.on_start.clone() {
                    start_hook(app.server.port, app.server.token.clone(), path);
                }
                // background.timer: the same GET every few minutes, for as long as the app runs.
                if let Some(t) = app.m.background.timer.clone() {
                    let (port, token) = (app.server.port, app.server.token.clone());
                    std::thread::spawn(move || loop {
                        std::thread::sleep(Duration::from_secs(u64::from(t.minutes) * 60));
                        get_path(port, &token, &t.path);
                    });
                }
                // Started at login: wait in the tray. The panel may come up after the app, so it gets `TRAY_WAIT`; with
                // no tray by then (or no tray at all), the window opens minimised.
                let hidden = background && app.tray.is_some();
                if hidden && !app.has_tray() {
                    tray_wait = Some(Instant::now() + tray_wait_for());
                }
                if !hidden {
                    match app.open(target, &first, Some("main".into()), &json!({})) {
                        Ok(_) if background => {
                            if let Ok(w) = app.target(&json!({}), None) {
                                w.window.set_minimized(true);
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            fatal(&app.m.name, &format!("The window can't open: {e:#}"));
                            *flow = ControlFlow::Exit;
                        }
                    }
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                if app.keeps_running() && app.windows.len() == 1 && !app.has_tray() {
                    // Nowhere to come back from: it stays on, minimised.
                    if let Some(w) = app.windows.get(&window_id) {
                        w.window.set_minimized(true);
                    }
                } else {
                    app.windows.remove(&window_id);
                }
            }
            // Pages hear where their window went (phpxe.on('window.moved', …)): widgets remember their place.
            Event::WindowEvent { window_id, event: WindowEvent::Moved(p), .. } => {
                if let Some(w) = app.windows.get(&window_id) {
                    let l = p.to_logical::<f64>(w.window.scale_factor());
                    let _ = w.webview.evaluate_script(&format!("window.__phpxe_event && window.__phpxe_event('window.moved', {})", json!({"x": l.x.round(), "y": l.y.round()})));
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::Destroyed, .. } => {
                app.windows.remove(&window_id);
            }
            // The page (and the views under a bar) follow the window's size where the system's web view doesn't lay
            // them out itself.
            Event::WindowEvent { window_id, event: WindowEvent::Resized(size), .. } => {
                if let Some(w) = app.windows.get(&window_id) {
                    let scale = w.window.scale_factor();
                    w.webview.resized(size, scale);
                    if let Some(v) = &w.views {
                        v.resized(size, scale);
                    }
                }
            }
            Event::UserEvent(e) => app.handle(e, target, flow),
            _ => {}
        }
        if last_check.elapsed() > Duration::from_millis(500) {
            last_check = Instant::now();
            app.tick();
            if let Some(why) = app.server.stopped() {
                fatal(&app.m.name, &format!("The app stopped working.\n\n{why}"));
                app.windows.clear();
            }
            if let Some(until) = tray_wait {
                if app.has_tray() || !app.windows.is_empty() {
                    tray_wait = None;
                } else if Instant::now() > until {
                    tray_wait = None;
                    if app.open(target, &first, Some("main".into()), &json!({})).is_ok() {
                        if let Ok(w) = app.target(&json!({}), None) {
                            w.window.set_minimized(true);
                        }
                    }
                }
            }
        }
        // The last window closed: the end, unless the app keeps running in the tray. A panel that showed the icon
        // earlier in this run but doesn't now still counts: its watcher comes and goes (the lock screen on GNOME
        // unloads the AppIndicator extension, a shell or panel restart), the icon registers again when it's back,
        // and a second start shows the app meanwhile. Leaving with the watcher made xe-agent and xe-cron "just
        // disappear". A tray no panel ever showed (a desktop without one) is no place to live: the app ends.
        if started && app.windows.is_empty() && tray_wait.is_none() && !(app.keeps_running() && app.tray_seen()) {
            app.leaving.get_or_insert("its last window closed");
            *flow = ControlFlow::Exit;
        }
        if let ControlFlow::Exit = *flow {
            eprintln!("{} is stopping: {}", app.m.name, app.leaving.unwrap_or("asked to"));
            app.windows.clear();
            app.tray = None;
            app.server.stop();
            crate::platform::control_close(&control);
            // Leave now: GTK's loop only looks at ControlFlow::Exit when another event comes, and with every window
            // gone none may ever come (the window stayed on screen and the launcher never ended).
            std::process::exit(0);
        }
    })
}

/// background.onStart: one GET of the app's path once its server answers (with the run's token, as its windows have),
/// on a thread of its own; what it answers is ignored.
fn start_hook(port: u16, token: String, path: String) {
    std::thread::spawn(move || {
        for _ in 0..50 {
            if get_path(port, &token, &path) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// One GET of the app's own path (start hook, timer); false = the server didn't answer.
fn get_path(port: u16, token: &str, path: &str) -> bool {
    let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
    let _ = c.set_read_timeout(Some(Duration::from_secs(300)));
    let req = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nCookie: phpxe_token={token}\r\nConnection: close\r\n\r\n");
    if c.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let _ = std::io::Read::read_to_end(&mut c, &mut Vec::new());
    true
}

fn fatal(title: &str, message: &str) {
    eprintln!("{message}");
    ui::message_box(None, title, message, MsgKind::Error, Buttons::Ok);
}

impl App {
    fn handle(&mut self, e: UserEvent, target: &EventLoopWindowTarget<UserEvent>, flow: &mut ControlFlow) {
        match e {
            UserEvent::Ready { window } => self.ready(window),
            UserEvent::Ipc { window, url, body } => {
                // Only the app's own pages may call (a page from elsewhere never gets the bridge, but be sure).
                if !same_origin(&url, &self.origin) {
                    return;
                }
                let Ok(msg) = serde_json::from_str::<Value>(&body) else { return };
                let Some(w) = self.windows.get(&window) else { return };
                if msg["key"].as_str() != Some(w.key.as_str()) {
                    if self.dev {
                        eprintln!("ignored a message to window.phpxe from a frame without the window's key (a framed page?)");
                    }
                    return;
                }
                let id = msg["id"].as_u64().unwrap_or(0);
                let cmd = msg["cmd"].as_str().unwrap_or("").to_string();
                let args = msg.get("args").cloned().unwrap_or(json!({}));
                let result = self.command(&cmd, &args, Some(window), false, target, flow);
                if let Some(w) = self.windows.get(&window) {
                    let (ok, value) = match result {
                        Ok(v) => (true, v),
                        Err(e) => (false, Value::String(format!("{e:#}"))),
                    };
                    let _ = w.webview.evaluate_script(&format!("window.__phpxe_reply && window.__phpxe_reply({id}, {ok}, {value})"));
                }
            }
            UserEvent::Control { cmd, args, reply } => {
                let result = self.command(&cmd, &args, None, true, target, flow).map_err(|e| format!("{e:#}"));
                let _ = reply.send(result);
            }
            UserEvent::NewWindow { url } => {
                if let Err(e) = self.open(target, &url, None, &json!({})) {
                    eprintln!("can't open a window: {e:#}");
                }
            }
            UserEvent::Title { window, title } => {
                if let Some(w) = self.windows.get(&window).filter(|w| self.m.window.title.is_none() || w.browser) {
                    {
                        w.window.set_title(if title.trim().is_empty() { &self.m.name } else { &title });
                    }
                }
            }
            UserEvent::Downloaded { path, ok } => {
                if ok {
                    if let Some(p) = path {
                        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        let shown = notify_rust::Notification::new()
                            .summary(&format!("Downloaded {name}"))
                            .body(&format!("Saved in {}", p.parent().map(|d| d.display().to_string()).unwrap_or_default()))
                            .appname(&self.m.name)
                            .show();
                        if let Ok(h) = shown {
                            self.keep_notification(h);
                        }
                    }
                }
            }
            UserEvent::Reload => {
                for w in self.windows.values() {
                    let _ = w.webview.evaluate_script("location.reload()");
                }
            }
            UserEvent::Tray(what) => match what.as_str() {
                "quit" => {
                    self.leaving = Some("Quit in the tray menu");
                    *flow = ControlFlow::Exit;
                }
                _ => {
                    if let Err(e) = self.show(target) {
                        eprintln!("can't open the window: {e:#}");
                    }
                }
            },
            UserEvent::View { label, name, data } => {
                if let Some(w) = self.windows.values().find(|w| w.label == label) {
                    let _ = w.webview.evaluate_script(&format!("window.__phpxe_event && window.__phpxe_event({}, {})", json!(name), data));
                }
            }
            UserEvent::Shortcut { window, key } => {
                if let Some(w) = self.windows.get(&window) {
                    let _ = w.webview.evaluate_script(&format!("window.__phpxe_event && window.__phpxe_event('window.shortcut', {})", json!({"key": key})));
                }
            }
            #[cfg(windows)]
            UserEvent::ViewAsk { label, view, what } => {
                let Some(id) = self.windows.iter().find(|(_, w)| w.label == label).map(|(id, _)| *id) else { return };
                let Some(w) = self.windows.get(&id) else { return };
                let tell = |name: &'static str, data: Value| {
                    let _ = self.proxy.send_event(UserEvent::View { label: label.clone(), name, data });
                };
                match what {
                    ViewAsk::Fullscreen(on) => {
                        w.window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                        if let Some(views) = &w.views {
                            views.fullscreen(on);
                        }
                        if !view.is_empty() {
                            tell("view.fullscreen", json!({"view": view, "on": on}));
                        }
                    }
                    ViewAsk::Close => {
                        if let Some(views) = &w.views {
                            let _ = views.close(&view);
                        }
                        tell("view.closed", json!({"view": view}));
                    }
                }
            }
        }
    }

    /// A window's page has committed (or `SHOW_ANYWAY` passed): it's shown, on its layer, focused if asked meanwhile.
    fn ready(&mut self, window: WindowId) {
        if let Some(w) = self.windows.get_mut(&window) {
            if w.waiting {
                w.waiting = false;
                // Once more before it shows: the screen's scale or work area may have settled since it was made.
                if !w.window.is_maximized() && w.window.fullscreen().is_none() {
                    ui::fit_to_screen(&w.window);
                }
                w.window.set_visible(true);
                ui::keep_layer(&w.window, &w.layer);
                if w.focus_when_shown {
                    w.window.set_focus();
                }
            }
        }
    }

    /// Every half second: a window whose page hasn't committed by `SHOW_ANYWAY` (a slow first answer, an error) is
    /// shown all the same, and the pages run their own checks (where the system's web view has no timers of its own).
    fn tick(&mut self) {
        let mut show = Vec::new();
        for (id, w) in &self.windows {
            if w.waiting && w.opened_at.elapsed() >= SHOW_ANYWAY {
                show.push(*id);
            }
            w.webview.tick();
            if let Some(v) = &w.views {
                v.tick();
            }
        }
        for id in show {
            self.ready(id);
        }
    }

    /// Stays on when its last window closes (the app's own choice, else its manifest's).
    fn keeps_running(&self) -> bool {
        self.keep_override.unwrap_or_else(|| self.m.keeps_running())
    }

    /// A tray icon a panel shows right now (not just one waiting for a panel).
    fn has_tray(&self) -> bool {
        self.tray.as_ref().is_some_and(|t| t.shown())
    }

    /// A tray icon a panel has shown in this run: where the app lives on without windows, even while the panel's
    /// watcher is away.
    fn tray_seen(&self) -> bool {
        self.tray.as_ref().is_some_and(|t| t.seen())
    }

    /// Brings the app forward: its main window (or any), else a new main window on the start page.
    fn show(&mut self, target: &EventLoopWindowTarget<UserEvent>) -> Result<()> {
        let id = self.windows.iter().find(|(_, w)| w.label == "main").or_else(|| self.windows.iter().find(|(_, w)| !w.desktop && !w.browser)).map(|(id, _)| *id);
        if let Some(w) = id.and_then(|id| self.windows.get_mut(&id)) {
            if w.waiting {
                w.waiting = false;
                ui::keep_layer(&w.window, &w.layer);
            }
            w.window.set_visible(true);
            w.window.set_minimized(false);
            w.window.set_focus();
        } else {
            let first = self.server.first_url(&self.m.start);
            self.open(target, &first, Some("main".into()), &json!({}))?;
        }
        Ok(())
    }

    /// The main window (else another of the app's own) goes to `page` (a path of the app) and comes forward; without
    /// one, a main window opens on it.
    fn go_to(&mut self, target: &EventLoopWindowTarget<UserEvent>, page: &str) -> Result<()> {
        let id = self.windows.iter().find(|(_, w)| w.label == "main").or_else(|| self.windows.iter().find(|(_, w)| !w.desktop && !w.browser)).map(|(id, _)| *id);
        match id {
            Some(_) => {
                let url = format!("{}{}", self.origin, page);
                if let Some(w) = id.and_then(|id| self.windows.get(&id)) {
                    w.webview.load_url(&url)?;
                }
                self.show(target)
            }
            None => {
                let first = self.server.first_url(page);
                self.open(target, &first, Some("main".into()), &json!({}))?;
                Ok(())
            }
        }
    }

    /// Opens a window on `url` (a path of the app, or a full address of it). Returns its label.
    fn open(&mut self, target: &EventLoopWindowTarget<UserEvent>, url: &str, label: Option<String>, opts: &Value) -> Result<String> {
        // An app page always loads through the run's token: the cookie it sets may not be there yet (an app started at
        // login opens a desktop window before any main window ever loaded), and the router answers nothing without it.
        let url = if url.starts_with('/') || same_origin(url, &self.origin) {
            let path = url.strip_prefix(self.origin.as_str()).unwrap_or(url);
            let path = if path.is_empty() || !path.starts_with('/') { format!("/{path}") } else { path.to_string() };
            if path.contains("__phpxe=") { format!("{}{}", self.origin, path) } else { self.server.first_url(&path) }
        } else if browser_url(url) && opts.get("browser").and_then(Value::as_bool).unwrap_or(false) {
            // A browser window: another site (a web project's own server, say), shown as it is. No bridge reaches it
            // (bridge.js only runs on the app's own origin) and it has no key, so it can't call the app.
            url.to_string()
        } else {
            bail!("a window shows the app's own pages: \"{url}\" isn't one (use shell.open for other addresses, or {{browser: true}} for an http(s) page in a window)");
        };
        let browser = !same_origin(&url, &self.origin);
        self.opened += 1;
        let label = label.unwrap_or_else(|| format!("window-{}", self.opened));
        if self.windows.values().any(|w| w.label == label) {
            bail!("there's already a window \"{label}\"");
        }
        let cfg = &self.m.window;
        let num = |k: &str, d: f64| opts.get(k).and_then(Value::as_f64).unwrap_or(d);
        let first = label == "main";
        let title = opts.get("title").and_then(Value::as_str).map(String::from).unwrap_or_else(|| self.m.title());
        // A desktop widget: no frame, see-through, below other windows, on every workspace, not in the taskbar, not
        // focused when it opens. Each of those can also be asked for alone.
        let desktop = opts.get("desktop").and_then(Value::as_bool).unwrap_or(false);
        let flag = |k: &str, d: bool| opts.get(k).and_then(Value::as_bool).unwrap_or(d);
        let layer = opts.get("layer").and_then(Value::as_str).unwrap_or(if desktop { "below" } else { "normal" });
        if !matches!(layer, "normal" | "below" | "above") {
            bail!("a window's layer is \"normal\", \"below\" or \"above\"");
        }
        let transparent = flag("transparent", desktop);
        let skip_taskbar = flag("skipTaskbar", desktop);
        // Key combinations the page wants told about (`window.shortcut`) whichever part of the window has the keyboard,
        // a view (another site's page) included: "ctrl+t", "ctrl+shift+tab", "alt+left", "f5".
        let shortcuts: ui::Shortcuts = std::rc::Rc::new(std::cell::RefCell::new(ui::parse_shortcuts(opts.get("shortcuts"))?));
        // A bar: the page takes `bar` pixels at the top and views (`view.open`) fill the rest.
        let bar = match opts.get("bar") {
            None => None,
            Some(v) => Some(v.as_f64().filter(|h| (1.0..=4000.0).contains(h)).ok_or_else(|| anyhow!("bar is the bar's height in pixels"))?),
        };
        // Hidden until its page has committed (`UserEvent::Ready`, else `SHOW_ANYWAY`): a WebKit view drawn before its
        // web process is up holds the whole UI thread for up to half a second, every window, waiting for a first frame.
        let mut wb = WindowBuilder::new()
            .with_visible(false)
            .with_title(&title)
            .with_inner_size(LogicalSize::new(num("width", cfg.width), num("height", cfg.height)))
            .with_resizable(flag("resizable", cfg.resizable || desktop))
            .with_decorations(cfg.decorations && !flag("frameless", desktop))
            .with_transparent(transparent)
            .with_always_on_bottom(layer == "below")
            .with_always_on_top(layer == "above")
            .with_visible_on_all_workspaces(flag("allWorkspaces", desktop))
            .with_focused(flag("focus", !desktop))
            .with_skip_taskbar(skip_taskbar)
            .with_maximized(first && cfg.maximized && !desktop);
        if let (Some(x), Some(y)) = (opts.get("x").and_then(Value::as_f64), opts.get("y").and_then(Value::as_f64)) {
            wb = wb.with_position(LogicalPosition::new(x, y));
        }
        // The manifest's smallest size is for the app's own windows, not a desktop widget's.
        if let (Some(w), Some(h), false) = (cfg.min_width, cfg.min_height, desktop) {
            wb = wb.with_min_inner_size(LogicalSize::new(w, h));
        }
        if first && cfg.fullscreen {
            wb = wb.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        if let Some((rgba, w, h)) = &self.icon {
            wb = wb.with_window_icon(Icon::from_rgba(rgba.clone(), *w, *h).ok());
        }
        let window = wb.build(target).context("the window")?;
        // A size the screen can't hold (a 900-pixel-high window on a laptop scaled to 150%) is cut to the room there is.
        if !(first && (cfg.fullscreen || cfg.maximized)) {
            ui::fit_to_screen(&window);
        }
        let id = window.id();
        let key = crate::server::token();
        let bridge = BRIDGE
            .replace("__KEY__", &json!(key).to_string())
            .replace("__ORIGIN__", &json!(self.origin).to_string())
            .replace("__LABEL__", &json!(label).to_string())
            .replace("__DEV__", if self.dev { "true" } else { "false" })
            .replace("__CONTEXT_MENU__", if cfg.context_menu { "true" } else { "false" });
        let background = if transparent { (0, 0, 0, 0) } else { cfg.background.as_deref().and_then(parse_colour).unwrap_or((255, 255, 255, 255)) };
        let (p1, p2, p3, p4) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let origin = self.origin.clone();
        let dev = self.dev;
        let params = ui::PageParams {
            window: id,
            label: label.clone(),
            browser,
            bar,
            skip_taskbar,
            shortcuts: shortcuts.clone(),
            proxy: self.proxy.clone(),
            origin: self.origin.clone(),
            token_root: self.server.first_url("/"),
            third_party_cookies: cfg.third_party_cookies,
        };
        let (webview, views) = ui::build_page(&mut self.ui, &window, params, move |b| {
            b.with_url(&url)
                .with_initialization_script(bridge)
                .with_devtools(dev || browser)
                .with_clipboard(true)
                .with_background_color(background)
                .with_transparent(transparent)
                .with_ipc_handler(move |req| {
                    let _ = p1.send_event(UserEvent::Ipc { window: id, url: req.uri().to_string(), body: req.body().clone() });
                })
                .with_new_window_req_handler(move |url, _features| {
                    if same_origin(&url, &origin) {
                        let _ = p2.send_event(UserEvent::NewWindow { url });
                    } else {
                        open_outside(&url);
                    }
                    NewWindowResponse::Deny
                })
                .with_download_completed_handler(move |_url, path, ok| {
                    let _ = p3.send_event(UserEvent::Downloaded { path, ok });
                })
                .with_document_title_changed_handler(move |title| {
                    let _ = p4.send_event(UserEvent::Title { window: id, title });
                })
        })?;
        self.windows.insert(id, Win { window, webview, label: label.clone(), desktop, browser, key, waiting: true, shortcuts, focus_when_shown: false, layer: layer.to_string(), opened_at: Instant::now(), views });
        Ok(label)
    }

    /// A view (`args.view`): the label of the window it's in, that window's views and the view's name.
    fn view(&self, args: &Value) -> Result<(String, ui::Views, String)> {
        let id = args.get("view").and_then(Value::as_str).ok_or_else(|| anyhow!("which view? (view)"))?;
        for w in self.windows.values() {
            if let Some(v) = w.views.as_ref().filter(|v| v.has(id)) {
                return Ok((w.label.clone(), v.clone(), id.to_string()));
            }
        }
        bail!("there's no view \"{id}\"")
    }

    /// The window a view goes into (`args.label`, else the caller's): its label and views; a window without a bar
    /// has no room for views.
    fn views_of(&self, args: &Value, from: Option<WindowId>) -> Result<(String, ui::Views)> {
        let w = self.target(args, from)?;
        match &w.views {
            Some(v) => Ok((w.label.clone(), v.clone())),
            None => bail!("the window \"{}\" has no bar: open it with {{bar: <height>}} to give it views", w.label),
        }
    }

    /// The window a command is about: `args.label`, else the one that asked, else the main one (else any).
    fn target(&self, args: &Value, from: Option<WindowId>) -> Result<&Win> {
        if let Some(l) = args.get("label").and_then(Value::as_str) {
            return self.windows.values().find(|w| w.label == l).ok_or_else(|| anyhow!("there's no window \"{l}\""));
        }
        if let Some(w) = from.and_then(|id| self.windows.get(&id)) {
            return Ok(w);
        }
        self.windows
            .values()
            .find(|w| w.label == "main")
            .or_else(|| self.windows.values().find(|w| !w.desktop && !w.browser))
            .or_else(|| self.windows.values().next())
            .ok_or_else(|| anyhow!("there's no window"))
    }

    fn command(
        &mut self,
        cmd: &str,
        args: &Value,
        from: Option<WindowId>,
        trusted: bool,
        target: &EventLoopWindowTarget<UserEvent>,
        flow: &mut ControlFlow,
    ) -> Result<Value> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(String::from);
        let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
        Ok(match cmd {
            "app.info" => json!({
                "id": self.m.id, "name": self.m.name, "version": self.m.version, "dev": self.dev,
                "data": self.places.data, "cache": self.places.cache, "app": self.places.app,
                "home": self.places.home, "downloads": self.places.downloads, "origin": self.origin,
                "launcher": env!("CARGO_PKG_VERSION"), "tray": self.has_tray(),
                "keepsRunning": self.keeps_running() && self.has_tray(),
                "autostart": crate::autostart::enabled(&self.m),
                "installed": crate::install::installed(&self.m).is_some(),
                "profile": self.profile, "profileDir": self.profile.as_deref().map(|p| self.places.profile_dir(p)), "class": self.class,
                "file": self.file,
            }),
            // Start at login: {on} switches it (needs the app installed); without, says whether it does.
            // Keep running in the tray when the last window closes, as the app decides now (a setting of its own);
            // null/absent = what its manifest says. Only where there's a tray.
            "app.keepRunning" => {
                if let Some(v) = args.get("on") {
                    self.keep_override = v.as_bool();
                }
                json!(self.keeps_running() && self.m.background.tray)
            }
            "app.autostart" => {
                if let Some(on) = args.get("on").and_then(Value::as_bool) {
                    if self.dev {
                        bail!("starting at login is for the installed app (not while developing)");
                    }
                    crate::autostart::set(&self.m, on)?;
                }
                json!(crate::autostart::enabled(&self.m))
            }
            // The tray icon's tooltip (e.g. "3 requests today") and whether it asks for attention.
            "tray.set" => {
                let Some(tray) = self.tray.as_ref() else { return Ok(json!(false)) };
                if let Some(t) = s("tooltip") {
                    tray.set_tooltip(&t);
                }
                if let Some(a) = args.get("attention").and_then(Value::as_bool) {
                    tray.set_attention(a);
                }
                json!(true)
            }
            "app.quit" => {
                self.leaving = Some("the app asked to (app.quit)");
                *flow = ControlFlow::Exit;
                Value::Null
            }
            // A second start of the app: show it, and open what it was given.
            "app.activate" => {
                let files: Vec<String> = args.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                let mut opened = false;
                if let Some(page) = crate::launch::page_option(&files) {
                    self.go_to(target, &page)?;
                    opened = true;
                }
                if let Some(pattern) = self.m.install.open_url.clone().filter(|_| !opened) {
                    // The first goes to the app's window (shown and focused), so opening one thing after another
                    // doesn't pile up windows; more than one at once opens the rest beside it.
                    for f in files.iter().filter(|f| !f.starts_with('-')) {
                        let url = open_url(&pattern, f);
                        if opened {
                            self.open(target, &url, None, &json!({}))?;
                        } else {
                            self.go_to(target, &url)?;
                        }
                        opened = true;
                    }
                }
                if !opened {
                    self.show(target)?;
                }
                Value::Null
            }
            "window.open" => {
                let url = s("url").ok_or_else(|| anyhow!("which page? (url)"))?;
                let label = s("label");
                json!(self.open(target, &url, label, args)?)
            }
            "window.close" => {
                let id = self.target(args, from)?.window.id();
                self.windows.remove(&id);
                Value::Null
            }
            "window.list" => json!(
                self.windows.values().map(|w| json!({"label": w.label, "title": w.window.title(), "url": w.webview.url().unwrap_or_default(), "desktop": w.desktop, "browser": w.browser, "views": w.views.as_ref().map(|v| v.count()).unwrap_or(0)})).collect::<Vec<_>>()
            ),
            "window.setTitle" => {
                self.target(args, from)?.window.set_title(&s("title").unwrap_or_default());
                Value::Null
            }
            "window.setSize" => {
                let w = args.get("width").and_then(Value::as_f64).ok_or_else(|| anyhow!("width?"))?;
                let h = args.get("height").and_then(Value::as_f64).ok_or_else(|| anyhow!("height?"))?;
                self.target(args, from)?.window.set_inner_size(LogicalSize::new(w, h));
                Value::Null
            }
            "window.minimize" => {
                self.target(args, from)?.window.set_minimized(on);
                Value::Null
            }
            "window.maximize" => {
                self.target(args, from)?.window.set_maximized(on);
                Value::Null
            }
            "window.fullscreen" => {
                self.target(args, from)?.window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                Value::Null
            }
            // Where a window is: {x, y} of its top left corner on the screen (logical pixels).
            "window.move" => {
                let x = args.get("x").and_then(Value::as_f64).ok_or_else(|| anyhow!("x?"))?;
                let y = args.get("y").and_then(Value::as_f64).ok_or_else(|| anyhow!("y?"))?;
                self.target(args, from)?.window.set_outer_position(LogicalPosition::new(x, y));
                Value::Null
            }
            "window.bounds" => {
                let w = &self.target(args, from)?.window;
                let sf = w.scale_factor();
                let at = w.outer_position().map(|p| p.to_logical::<f64>(sf)).unwrap_or(LogicalPosition::new(0.0, 0.0));
                let size = w.inner_size().to_logical::<f64>(sf);
                json!({"x": at.x.round(), "y": at.y.round(), "width": size.width.round(), "height": size.height.round()})
            }
            // Moves the window with the pointer while its button is held (a frameless window's handle: on mousedown).
            "window.drag" => {
                self.target(args, from)?.window.drag_window().map_err(|e| anyhow!("can't move the window: {e}"))?;
                Value::Null
            }
            // "normal", "below" (under other windows, like the desktop) or "above".
            "window.setLayer" => {
                let layer = s("layer").unwrap_or_default();
                let w = &self.target(args, from)?.window;
                match layer.as_str() {
                    "normal" | "below" | "above" => {
                        w.set_always_on_top(layer == "above");
                        w.set_always_on_bottom(layer == "below");
                    }
                    _ => bail!("a window's layer is \"normal\", \"below\" or \"above\""),
                }
                Value::Null
            }
            "window.alwaysOnTop" => {
                self.target(args, from)?.window.set_always_on_top(on);
                Value::Null
            }
            "window.focus" => {
                let id = self.target(args, from)?.window.id();
                let w = self.windows.get_mut(&id).expect("just found");
                if w.waiting {
                    // Focusing (gtk_window_present) would show it now, blank: it takes the focus when it appears.
                    w.focus_when_shown = true;
                } else {
                    w.window.set_minimized(false);
                    w.window.set_focus();
                }
                Value::Null
            }
            "window.reload" => {
                self.target(args, from)?.webview.reload()?;
                Value::Null
            }
            "window.devtools" => {
                if !self.dev {
                    bail!("the inspector is only there while developing (phpxe-desktop run)");
                }
                self.target(args, from)?.webview.open_devtools();
                Value::Null
            }
            // The bar's height (a window opened with `bar`); 0 hides it (a page gone full screen on its own terms).
            "window.setBar" => {
                let h = args.get("height").and_then(Value::as_f64).filter(|h| (0.0..=4000.0).contains(h)).ok_or_else(|| anyhow!("height?"))?;
                let id = self.target(args, from)?.window.id();
                let w = self.windows.get_mut(&id).ok_or_else(|| anyhow!("there's no window"))?;
                match &w.views {
                    // A window opened without a bar (an app's first window) becomes one: its page shrinks to the
                    // bar and the views take the rest.
                    None => {
                        if h < 1.0 {
                            bail!("the window \"{}\" has no bar", w.label);
                        }
                        w.views = Some(ui::add_bar(&w.webview, &w.window, &w.label, h)?);
                    }
                    Some(views) => views.set_bar(h)?,
                }
                Value::Null
            }
            // The key combinations a window's page hears about from now on (`window.shortcut`), replacing the list it
            // was opened with: [] = none. For a window the launcher opened (the app's first).
            "window.setShortcuts" => {
                let list = ui::parse_shortcuts(args.get("shortcuts"))?;
                let w = self.target(args, from)?;
                *w.shortcuts.borrow_mut() = list;
                Value::Null
            }
            // A view: a web page of any site under the bar, hidden until shown ({show: false} = a background tab).
            "view.open" => {
                let url = s("url").ok_or_else(|| anyhow!("which page? (url)"))?;
                if !view_url(&url) {
                    bail!("a view shows a web page: \"{url}\" isn't an http(s) address");
                }
                let show = args.get("show").and_then(Value::as_bool).unwrap_or(true);
                let id = self.target(args, from)?.window.id();
                let w = self.windows.get(&id).ok_or_else(|| anyhow!("there's no window"))?;
                let views = w.views.as_ref().ok_or_else(|| anyhow!("the window \"{}\" has no bar: open it with {{bar: <height>}} to give it views", w.label))?;
                json!(views.open(&mut self.ui, &w.window, &url, show)?)
            }
            "view.show" => {
                let (_, views, id) = self.view(args)?;
                views.show(&id)?;
                Value::Null
            }
            "view.close" => {
                let (_, views, id) = self.view(args)?;
                views.close(&id)?;
                Value::Null
            }
            "view.load" => {
                let url = s("url").ok_or_else(|| anyhow!("which page? (url)"))?;
                if !view_url(&url) {
                    bail!("a view shows a web page: \"{url}\" isn't an http(s) address");
                }
                let (_, views, id) = self.view(args)?;
                views.load(&id, &url)?;
                Value::Null
            }
            "view.back" => {
                let (_, views, id) = self.view(args)?;
                views.back(&id)?;
                Value::Null
            }
            "view.forward" => {
                let (_, views, id) = self.view(args)?;
                views.forward(&id)?;
                Value::Null
            }
            "view.reload" => {
                let (_, views, id) = self.view(args)?;
                views.reload(&id)?;
                Value::Null
            }
            "view.stop" => {
                let (_, views, id) = self.view(args)?;
                views.stop(&id)?;
                Value::Null
            }
            // The page's zoom (1 = as it is), kept while the view lives.
            "view.zoom" => {
                let z = args.get("zoom").and_then(Value::as_f64).filter(|z| (0.25..=5.0).contains(z)).ok_or_else(|| anyhow!("zoom is between 0.25 and 5"))?;
                let (_, views, id) = self.view(args)?;
                views.zoom(&id, z)?;
                Value::Null
            }
            // The view goes to another window with a bar (`label`), as a tab there, shown unless {show: false}: a
            // page the bar decided belongs in a window of its own.
            "view.move" => {
                let (_, views, id) = self.view(args)?;
                let label = s("label").ok_or_else(|| anyhow!("to which window? (label)"))?;
                let (_, to) = self.views_of(&json!({"label": label}), None)?;
                views.move_to(&id, &to, args.get("show").and_then(Value::as_bool).unwrap_or(true))?;
                Value::Null
            }
            // Every view of a window (`label`, else the caller's), or of every window without one: what a tab strip shows.
            "view.list" => {
                let mut list = Vec::new();
                let only = s("label");
                let wins: Vec<&Win> = if only.is_some() || from.is_some() {
                    vec![self.target(args, from)?]
                } else {
                    self.windows.values().collect()
                };
                for w in wins {
                    if let Some(views) = &w.views {
                        list.extend(views.list(&w.label));
                    }
                }
                Value::Array(list)
            }
            "view.devtools" => {
                if !self.dev {
                    bail!("the inspector is only there while developing (phpxe-desktop run)");
                }
                let (_, views, id) = self.view(args)?;
                views.devtools(&id)?;
                Value::Null
            }
            "events.emit" => {
                let name = s("name").ok_or_else(|| anyhow!("which event? (name)"))?;
                let data = args.get("data").cloned().unwrap_or(Value::Null);
                let js = format!("window.__phpxe_event && window.__phpxe_event({}, {})", json!(name), data);
                if args.get("label").is_some() {
                    self.target(args, from)?.webview.evaluate_script(&js)?;
                } else {
                    for w in self.windows.values() {
                        let _ = w.webview.evaluate_script(&js);
                    }
                }
                Value::Null
            }
            "dialog.open" => {
                let multiple = args.get("multiple").and_then(Value::as_bool).unwrap_or(false);
                let kind = if args.get("directory").and_then(Value::as_bool).unwrap_or(false) { FileKind::Folder } else { FileKind::Open };
                let parent = self.target(args, from).ok().map(|w| &w.window);
                json!(ui::file_dialog(parent, args, kind, multiple))
            }
            "dialog.save" => {
                let parent = self.target(args, from).ok().map(|w| &w.window);
                json!(ui::file_dialog(parent, args, FileKind::Save, false).into_iter().next())
            }
            "dialog.message" => {
                let kind = match s("kind").as_deref() {
                    Some("warning") => MsgKind::Warning,
                    Some("error") => MsgKind::Error,
                    _ => MsgKind::Info,
                };
                let buttons = match s("buttons").as_deref() {
                    Some("okcancel") => Buttons::OkCancel,
                    Some("yesno") => Buttons::YesNo,
                    _ => Buttons::Ok,
                };
                let parent = self.target(args, from).ok().map(|w| &w.window);
                let title = s("title").unwrap_or_else(|| self.m.name.clone());
                json!(ui::message_box(parent, &title, &s("message").unwrap_or_default(), kind, buttons))
            }
            "notify" => {
                let mut n = notify_rust::Notification::new();
                n.summary(&s("title").unwrap_or_else(|| self.m.name.clone())).body(&s("body").unwrap_or_default()).appname(&self.m.name);
                // Desktops name and group a notification by its app's .desktop file once there is one: a profile's own
                // entry (<id>.<profile>.desktop, written by the app) when it has one, else the app's.
                #[cfg(target_os = "linux")]
                {
                    let own = self.profile.is_some() && dirs::data_dir().is_some_and(|d| d.join("applications").join(format!("{}.desktop", self.class)).is_file());
                    if own {
                        n.hint(notify_rust::Hint::DesktopEntry(self.class.clone()));
                    } else if crate::install::installed(&self.m).is_some() {
                        n.hint(notify_rust::Hint::DesktopEntry(self.m.id.clone()));
                    }
                }
                if let Some(icon) = &self.m.window.icon {
                    n.icon(&self.places.app.join(icon).to_string_lossy());
                }
                let h = n.show().map_err(|e| anyhow!("the notification couldn't be shown: {e}"))?;
                self.keep_notification(h);
                Value::Null
            }
            "clipboard.read" => json!(self.clipboard()?.get_text().unwrap_or_default()),
            "clipboard.write" => {
                self.clipboard()?.set_text(s("text").unwrap_or_default())?;
                Value::Null
            }
            "shell.open" => {
                let t = s("target").ok_or_else(|| anyhow!("open what? (target)"))?;
                let web = ["http://", "https://", "mailto:"].iter().any(|p| t.to_lowercase().starts_with(p));
                if web {
                    open::that_detached(&t)?;
                } else if trusted {
                    // Files and folders only from PHP (it can reach them anyway); a page can only open web addresses.
                    if !Path::new(&t).exists() {
                        bail!("{t} doesn't exist");
                    }
                    open::that_detached(&t)?;
                } else {
                    bail!("a page can open web addresses (http, https, mailto); files are opened from PHP");
                }
                Value::Null
            }
            "shell.start" => {
                // A program started on its own (another app, a long job), from PHP only: it outlives this app, in its
                // own session on Linux and outside the PHP server's job on Windows (a program PHP starts itself ends
                // with the app there).
                if !trusted {
                    bail!("a page can't start programs; PHP starts them (Desktop::Start)");
                }
                let program = PathBuf::from(s("program").ok_or_else(|| anyhow!("start what? (program)"))?);
                if !program.is_file() {
                    bail!("{} doesn't exist", program.display());
                }
                let args: Vec<String> = args.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
                let cwd = s("cwd").map(PathBuf::from);
                if let Some(d) = &cwd {
                    if !d.is_dir() {
                        bail!("{} isn't a folder", d.display());
                    }
                }
                let pid = crate::platform::spawn_detached(&program, &args, cwd.as_deref()).with_context(|| format!("{} couldn't be started", program.display()))?;
                json!({ "pid": pid })
            }
            _ => bail!("there's no command \"{cmd}\""),
        })
    }

    /// Keeps a notification's connection open (see `notifications`); the oldest go past `KEEP_NOTIFICATIONS`.
    fn keep_notification(&mut self, h: notify_rust::NotificationHandle) {
        const KEEP_NOTIFICATIONS: usize = 20;
        self.notifications.push_back(h);
        while self.notifications.len() > KEEP_NOTIFICATIONS {
            self.notifications.pop_front();
        }
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|e| anyhow!("the clipboard isn't available: {e}"))?);
        }
        Ok(self.clipboard.as_mut().unwrap())
    }

}

/// `dialog.open/save` `filters`: [{name, extensions: [...]}] → (name, extensions), only those with extensions.
fn filters(args: &Value) -> Vec<(String, Vec<String>)> {
    args.get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let ext: Vec<String> = f.get("extensions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
            (!ext.is_empty()).then(|| (f.get("name").and_then(Value::as_str).unwrap_or("Files").to_string(), ext))
        })
        .collect()
}

/// "http://127.0.0.1:4000/x" is on "http://127.0.0.1:4000".
/// An address a browser window may show: http(s), nothing else (no file:, no data:, no app schemes).
fn browser_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://")) && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// What a view may be sent to: a web page, or nothing yet.
fn view_url(url: &str) -> bool {
    browser_url(url) || url == "about:blank"
}

// region Shortcuts

/// The modifiers of a shortcut ("ctrl+shift+t"): what both systems match a key press against.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct ShortcutMods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// "Ctrl+Shift+Tab" → its modifiers and the key, lower case ("tab"); None for anything that isn't one key with
/// modifiers ("ctrl", "ctrl+t+u", "ctrl+"). Each system then names the key its own way (`ui::parse_shortcuts`).
fn split_shortcut(shortcut: &str) -> Option<(ShortcutMods, String)> {
    let mut mods = ShortcutMods::default();
    let mut key: Option<String> = None;
    for part in shortcut.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" => mods.alt = true,
            "super" | "meta" | "cmd" | "win" => mods.meta = true,
            "" => return None,
            k => {
                if key.is_some() {
                    return None;
                }
                key = Some(k.to_string());
            }
        }
    }
    Some((mods, key?))
}

// endregion

/// The address a window loads again through the token after the router's 403 (`X-Phpxe-Token: missing`): `uri` (on
/// `origin`) with `__phpxe=<token>` added to its query, the fragment kept; None off the origin.
fn rejoin_url(uri: &str, origin: &str, token: &str) -> Option<String> {
    let path = uri.strip_prefix(origin)?;
    let (path, fragment) = path.split_once('#').map_or((path, String::new()), |(p, f)| (p, format!("#{f}")));
    let path = if path.is_empty() { "/" } else { path };
    let sep = if path.contains('?') { '&' } else { '?' };
    Some(format!("{origin}{path}{sep}__phpxe={token}{fragment}"))
}

fn same_origin(url: &str, origin: &str) -> bool {
    url == origin || url.starts_with(&format!("{origin}/")) || url.starts_with(&format!("{origin}?")) || url.starts_with(&format!("{origin}#"))
}

/// Whether a window of the app may show `url`: the app's own pages, or a blank page.
fn stays_in_app(url: &str, origin: &str) -> bool {
    url.is_empty() || url == "about:blank" || same_origin(url, origin)
}

fn open_outside(url: &str) {
    let l = url.to_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") {
        let _ = open::that_detached(url);
    }
}

/// The manifest's install.openUrl with a file: "/open?path={path}".
pub fn open_url(pattern: &str, file: &str) -> String {
    let abs = crate::platform::real_path(Path::new(file)).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| file.to_string());
    pattern.replace("{path}", &percent_encoding::utf8_percent_encode(&abs, percent_encoding::NON_ALPHANUMERIC).to_string())
}

fn parse_colour(c: &str) -> Option<(u8, u8, u8, u8)> {
    let h = c.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8, 255))
}

fn load_png(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => data.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return None,
    };
    Some((rgba, info.width, info.height))
}

/// Where a window (`x, y, w, h`, frame included) goes so that it's whole inside `area` (`left, top, right, bottom`: a
/// screen without its taskbar): never larger than the area, moved only as far as needed. None when it already fits.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn fit_rect(win: (i32, i32, i32, i32), area: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (x, y, w, h) = win;
    let (left, top, right, bottom) = area;
    if right <= left || bottom <= top {
        return None;
    }
    let (w2, h2) = (w.min(right - left), h.min(bottom - top));
    let x2 = x.min(right - w2).max(left);
    let y2 = y.min(bottom - h2).max(top);
    ((x2, y2, w2, h2) != win).then_some((x2, y2, w2, h2))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_are_cut_to_the_screen() {
        let area = (0, 0, 1280, 672); // 1280x720 with a 48-pixel taskbar
        assert_eq!(fit_rect((100, 50, 800, 600), area), None);
        assert_eq!(fit_rect((190, 0, 900, 800), area), Some((190, 0, 900, 672)), "too tall: cut, not moved sideways");
        assert_eq!(fit_rect((600, 300, 800, 500), area), Some((480, 172, 800, 500)), "hanging off: moved back in");
        assert_eq!(fit_rect((-20, -10, 2000, 500), area), Some((0, 0, 1280, 500)));
        assert_eq!(fit_rect((1400, 100, 400, 300), (1280, 0, 3200, 1040)), None, "a second screen has its own area");
        assert_eq!(fit_rect((0, 0, 10, 10), (5, 5, 5, 5)), None, "no area known");
    }

    use super::*;

    #[test]
    fn dates_are_formatted_without_a_date_crate() {
        assert_eq!(date_time(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(date_time(951_782_400), "2000-02-29 00:00:00 UTC", "a leap day");
        assert_eq!(date_time(1_798_951_800), "2027-01-03 04:50:00 UTC");
        assert_eq!(date_time(1_766_208_600), "2025-12-20 05:30:00 UTC");
    }

    #[test]
    fn a_third_crash_within_a_minute_is_too_many() {
        let mut c = Crashes::default();
        let t = Instant::now();
        assert!(!c.too_many(t));
        assert!(!c.too_many(t + Duration::from_secs(20)));
        assert!(c.too_many(t + Duration::from_secs(40)), "the third");
        let mut c = Crashes::default();
        assert!(!c.too_many(t));
        assert!(!c.too_many(t + Duration::from_secs(30)));
        assert!(!c.too_many(t + Duration::from_secs(61)), "the first one is over a minute old");
        assert!(c.too_many(t + Duration::from_secs(62)));
    }

    #[test]
    fn the_crash_page_escapes_and_links_the_address() {
        let h = crash_page("https://x.test/a?b=1&c=<2>", "crashed", Some(Path::new("/home/me/.cache/app/logs/launcher.log")));
        assert!(h.contains("href=\"https://x.test/a?b=1&amp;c=&lt;2&gt;\""), "{h}");
        assert!(h.contains("<code>/home/me/.cache/app/logs/launcher.log</code>"));
        assert!(h.contains("crashed three times in a minute"));
        assert!(!crash_page("https://x.test/", "ended", None).contains("<code>/"), "no log, no path");
    }

    #[test]
    fn shortcuts_split_into_modifiers_and_one_key() {
        let m = |ctrl, shift, alt, meta| ShortcutMods { ctrl, shift, alt, meta };
        assert_eq!(split_shortcut("ctrl+t"), Some((m(true, false, false, false), "t".into())));
        assert_eq!(split_shortcut("Ctrl+Shift+Tab"), Some((m(true, true, false, false), "tab".into())));
        assert_eq!(split_shortcut("alt+left"), Some((m(false, false, true, false), "left".into())));
        assert_eq!(split_shortcut("super+pagedown"), Some((m(false, false, false, true), "pagedown".into())));
        assert_eq!(split_shortcut("f5"), Some((m(false, false, false, false), "f5".into())));
        assert_eq!(split_shortcut("ctrl"), None, "no key");
        assert_eq!(split_shortcut("ctrl+t+u"), None, "two keys");
        assert_eq!(split_shortcut("ctrl+"), None, "nothing after +");
    }

    #[test]
    fn the_rejoin_address_carries_the_token() {
        let o = "http://127.0.0.1:4000";
        assert_eq!(rejoin_url("http://127.0.0.1:4000/a/b", o, "T").as_deref(), Some("http://127.0.0.1:4000/a/b?__phpxe=T"));
        assert_eq!(rejoin_url("http://127.0.0.1:4000/a?x=1#top", o, "T").as_deref(), Some("http://127.0.0.1:4000/a?x=1&__phpxe=T#top"));
        assert_eq!(rejoin_url("http://127.0.0.1:4000", o, "T").as_deref(), Some("http://127.0.0.1:4000/?__phpxe=T"));
        assert_eq!(rejoin_url("https://other.test/", o, "T"), None);
        assert_eq!(filters(&json!({"filters": [{"name": "Images", "extensions": ["png", "jpg"]}, {"name": "None"}]})), vec![("Images".to_string(), vec!["png".to_string(), "jpg".to_string()])]);
    }
}

// region Control socket

/// The channel PHP (and a second start of the app) talks through (platform.rs: a socket only this user can open, or
/// a port with a key only this user can read): every command but "app.activate" (a second start) and "app.quit"
/// (`phpxe-desktop stop`, xe-control's Stop) needs the run's token: those two do what the user's own desktop can do
/// anyway, show the app or end it.
fn control_thread(listener: crate::platform::ControlListener, token: String, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let (token, proxy) = (token.clone(), proxy.clone());
            std::thread::spawn(move || {
                let _ = serve(conn, &token, &proxy);
            });
        }
    });
}

fn serve(conn: crate::platform::ControlStream, token: &str, proxy: &EventLoopProxy<UserEvent>) -> Result<()> {
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut writer = conn;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 {
        let answer = match serde_json::from_str::<Value>(&line) {
            Err(_) => json!({"ok": false, "error": "that isn't JSON"}),
            Ok(msg) => {
                let cmd = msg["cmd"].as_str().unwrap_or("").to_string();
                if cmd != "app.activate" && cmd != "app.quit" && msg["token"].as_str() != Some(token) {
                    json!({"ok": false, "error": "wrong token"})
                } else {
                    let (tx, rx) = mpsc::channel();
                    let args = msg.get("args").cloned().unwrap_or(json!({}));
                    if proxy.send_event(UserEvent::Control { cmd, args, reply: tx }).is_err() {
                        json!({"ok": false, "error": "the app is closing"})
                    } else {
                        match rx.recv() {
                            Ok(Ok(v)) => json!({"ok": true, "result": v}),
                            Ok(Err(e)) => json!({"ok": false, "error": e}),
                            Err(_) => json!({"ok": false, "error": "the app is closing"}),
                        }
                    }
                }
            }
        };
        writer.write_all(format!("{answer}\n").as_bytes())?;
        line.clear();
    }
    Ok(())
}

/// A second start: hands its arguments to the running app. True when one was running.
pub fn activate_running(path: &Path, args: &[String]) -> bool {
    let Ok(mut conn) = crate::platform::control_connect(path) else { return false };
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    let files: Vec<String> = args.iter().map(|a| if a.starts_with('-') { a.clone() } else { crate::platform::real_path(Path::new(a)).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| a.clone()) }).collect();
    if conn.write_all(format!("{}\n", json!({"cmd": "app.activate", "args": {"args": files}})).as_bytes()).is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).is_ok() && !line.is_empty()
}

// endregion


/// How long a page may take to answer the window's check (a trivial script, sent every `CHECK_EVERY`) before its
/// process is restarted. A page busy that long is stuck as far as anyone using it can tell.
pub(crate) const HUNG_FOR: Duration = Duration::from_secs(15);
pub(crate) const CHECK_EVERY: Duration = Duration::from_secs(5);

/// A window whose page hasn't committed by then (a slow first answer, an error) is shown all the same.
const SHOW_ANYWAY: Duration = Duration::from_secs(3);
/// How long an app started at login waits for the panel's tray before showing its window (minimised) instead.
const TRAY_WAIT: Duration = Duration::from_secs(30);

/// `TRAY_WAIT`, or PHPXE_TRAY_WAIT seconds (tests).
fn tray_wait_for() -> Duration {
    std::env::var("PHPXE_TRAY_WAIT").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs).unwrap_or(TRAY_WAIT)
}

/// Where the launcher's own output goes for an installed app (`keep_log`); none while developing or on a terminal.
pub(crate) static LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// An installed app's output (the launcher's notes, WebKit's and GStreamer's messages, a panic) would be lost: the
/// menu, and apps that start others (xe-web's site windows), give it no terminal. Each of stdout and stderr that
/// isn't a terminal goes to `path` instead (appended; turned over past 2 MB like php.log), after a line saying what
/// started, so a window that died leaves its last words there. On a terminal nothing changes.
pub fn keep_log(path: &Path, what: &str) {
    use std::io::{IsTerminal, Write};
    let (out, err) = (!std::io::stdout().is_terminal(), !std::io::stderr().is_terminal());
    if !out && !err {
        return;
    }
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if std::fs::metadata(path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = writeln!(f, "---- {what} started {}", date_time(secs));
    crate::platform::redirect_output(&f, out, err);
    let _ = LOG_FILE.set(path.to_path_buf());
}

/// A crash of the window process itself (a segmentation fault inside WebKit, a graphics driver or GStreamer) said
/// nothing: a shell printed "Segmentation fault" at best, the menu nothing at all. On Linux the fatal signals get a
/// handler that writes which signal and the stack to stderr (`platform::crash_notes`); Windows writes a minidump
/// of its own (Windows Error Reporting) and nothing is added here.
pub fn crash_notes() {
    crate::platform::crash_notes();
}

/// `secs` since the Unix epoch as "2026-12-20 05:30:00 UTC" (no date crate: the launcher stays small).
pub fn date_time(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} UTC")
}

/// Ends of a page's process close together: `too_many` = the third within `CRASH_WINDOW`, when loading the page
/// again would only crash it again (a video the decoder can't take crashes the moment it plays).
#[derive(Default)]
pub(crate) struct Crashes(Vec<Instant>);

const CRASH_WINDOW: Duration = Duration::from_secs(60);
const CRASHES_TOLERATED: usize = 2;

impl Crashes {
    fn too_many(&mut self, now: Instant) -> bool {
        self.0.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        self.0.push(now);
        self.0.len() > CRASHES_TOLERATED
    }
}

/// The page shown when a page's process keeps dying: what happened, where the details are and what to try, with a
/// link that loads the page again (a plain link: the page has no bridge).
pub(crate) fn crash_page(url: &str, why: &str, log: Option<&Path>) -> String {
    let e = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let details = match log {
        Some(p) => format!("<p>What the page's process said is in <code>{}</code>.</p>", e(&p.to_string_lossy())),
        None => String::new(),
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>The page keeps stopping</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:40em;margin:3em auto;padding:0 1.5em;color:#222;background:#fff}}h1{{font-size:1.4em}}code{{word-break:break-all}}a.again{{display:inline-block;margin-top:1em;padding:.5em 1.2em;border:1px solid #888;border-radius:6px;color:inherit;text-decoration:none}}@media(prefers-color-scheme:dark){{body{{color:#ddd;background:#1e1e1e}}}}</style></head><body>\
<h1>The page keeps stopping</h1>\
<p>The process showing <code>{url}</code> {why} three times in a minute, so it wasn't started again.</p>\
<p>When it happens while a video plays, the computer's video decoder or graphics driver is the usual cause: in xe-control (or <code>phpxe-desktop settings</code>) turn <b>hardware video decoding</b> off, then, if it goes on, the <b>DMA-BUF renderer</b>, then <b>accelerated compositing</b>.</p>\
{details}\
<p><a class=\"again\" href=\"{url}\">Load the page again</a></p></body></html>",
        url = e(url),
        why = e(why),
    )
}
