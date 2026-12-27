//! The windows: each one a native window filled by a webview showing the app's PHP, with `window.phpxe` (bridge.js)
//! for the page and a control socket for PHP (Desktop.php). Both arrive here as commands, run on the UI thread.

use crate::manifest::{Manifest, Places};
use crate::server::Server;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::unix::{EventLoopBuilderExtUnix, WindowBuilderExtUnix, WindowExtUnix};
use tao::window::{Fullscreen, Icon, Window, WindowBuilder, WindowId};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtUnix};

const BRIDGE: &str = include_str!("../assets/bridge.js");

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
}

pub struct Config {
    pub manifest: Manifest,
    pub places: Places,
    pub server: Server,
    pub dev: bool,
    /// The path the first window opens.
    pub start: String,
    pub control: PathBuf,
    pub control_listener: UnixListener,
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
    webview: WebView,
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
    shortcuts: Shortcuts,
    /// `window.focus` came before it was shown: it takes the focus when it appears.
    focus_when_shown: bool,
    /// normal | below | above, asked again when it's first shown.
    layer: String,
    /// `window.open` with `bar`: the app's page is a bar at the top and this stack of views (tabs: web pages of any
    /// site, `view.*`) fills the rest. The stack is named after the window, so a view finds its window by it.
    views: Option<gtk::Stack>,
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
    context: WebContext,
    /// WebKit's own context behind `context` (wry keeps it to itself): taken from the first window's page, for views.
    webkit: Option<webkit2gtk::WebContext>,
    /// Where WebKit keeps the pages' icons (views report them as `view.icon`; WebKit only keeps them with a database).
    favicons: PathBuf,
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
    // Docks and window lists match windows to the installed menu entry (StartupWMClass = the id) by WM_CLASS on X11
    // and the app id on Wayland, both taken from the program name, which is the file's name unless set. A profile
    // is its own entry (`<id>.<profile>`): a web site wrapped as an app gets its own icon in the dock.
    let class = match &config.profile {
        Some(p) => format!("{}.{p}", config.manifest.id),
        None => config.manifest.id.clone(),
    };
    gtk::glib::set_prgname(Some(class.as_str()));
    // A GTK application id is also a D-Bus name: a second process with the same one only forwards "activate" to the
    // first and exits. That is single-instance by GTK, and only right for the installed copy of a single-instance app
    // (which phpxe-desktop already hands over through its control socket). A dev run (`phpxe-desktop run`) must
    // start beside the installed copy that may be running (xe-developer running its own clone), and a
    // multi-instance app must open again. A profile run is single-instance by its own control socket alone.
    if !config.dev && config.manifest.single_instance && config.profile.is_none() {
        builder.with_app_id(config.manifest.id.clone());
    }
    // An app that places its own windows (desktop widgets) prefers X11 (XWayland on a Wayland desktop): Wayland lets no
    // window choose where it goes or stay below the others. GDK_BACKEND, the computer's setting, still wins.
    if let Some(b) = &config.manifest.window.backend {
        gtk::gdk::set_allowed_backends(&format!("{b},*"));
    }
    let event_loop = builder.build();
    // (gdk needs GTK started, which building the event loop does; no window exists yet.)
    gtk::gdk::set_program_class(&class);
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
        context: WebContext::new(Some(store.clone())),
        webkit: None,
        favicons: store.join("favicons"),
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
            Event::UserEvent(e) => app.handle(e, target, flow),
            _ => {}
        }
        if last_check.elapsed() > Duration::from_millis(500) {
            last_check = Instant::now();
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
            let _ = std::fs::remove_file(&control);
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
    message_box(None, title, message, gtk::MessageType::Error, gtk::ButtonsType::Ok);
}

/// A message box on the UI thread (the one tao runs GTK on), modal to `parent`; true = OK or Yes. Never rfd's here: it
/// hands the box to a GTK thread of its own and blocks this one until it's answered, but only this thread can run what
/// it queued, so the window froze for good.
fn message_box(parent: Option<&gtk::ApplicationWindow>, title: &str, message: &str, kind: gtk::MessageType, buttons: gtk::ButtonsType) -> bool {
    use gtk::prelude::*;
    let d = gtk::MessageDialog::new(parent, gtk::DialogFlags::MODAL, kind, buttons, title);
    d.set_title(title);
    d.set_secondary_text(Some(message));
    let answer = d.run();
    // SAFETY: made here, and nothing else holds it.
    unsafe { d.destroy() };
    matches!(answer, gtk::ResponseType::Ok | gtk::ResponseType::Yes)
}

impl App {
    fn handle(&mut self, e: UserEvent, target: &EventLoopWindowTarget<UserEvent>, flow: &mut ControlFlow) {
        match e {
            UserEvent::Ready { window } => {
                if let Some(w) = self.windows.get_mut(&window) {
                    if w.waiting {
                        w.waiting = false;
                        w.window.set_visible(true);
                        keep_layer(&w.window, &w.layer);
                        if w.focus_when_shown {
                            w.window.set_focus();
                        }
                    }
                }
            }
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
                keep_layer(&w.window, &w.layer);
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
        let shortcuts: Shortcuts = std::rc::Rc::new(std::cell::RefCell::new(parse_shortcuts(opts.get("shortcuts"))?));
        // A bar: the page takes `bar` pixels at the top and views (`view.open`) fill the rest.
        let bar = match opts.get("bar") {
            None => None,
            Some(v) => Some(v.as_f64().filter(|h| (1.0..=4000.0).contains(h)).ok_or_else(|| anyhow!("bar is the bar's height in pixels"))?),
        };
        // Hidden until its page has committed (`UserEvent::Ready`): a WebKit view drawn before its web process is up
        // holds the whole UI thread for up to half a second, every window, waiting for a first frame.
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
        if skip_taskbar {
            gtk::prelude::GtkWindowExt::set_skip_pager_hint(window.gtk_window(), true);
        }
        let id = window.id();
        {
            // The window hears every key first, whichever widget has the focus (GTK's own handler, which hands the key
            // to the focused widget, runs after this one), so a shortcut never reaches a view's page.
            use gtk::prelude::WidgetExt;
            let p = self.proxy.clone();
            let shortcuts = shortcuts.clone();
            window.gtk_window().connect_key_press_event(move |_, e| {
                use gtk::gdk::keys::constants as k;
                let shortcuts = shortcuts.borrow();
                if shortcuts.is_empty() {
                    return gtk::glib::Propagation::Proceed;
                }
                let state = e.state() & gtk::accelerator_get_default_mod_mask();
                // Shift+Tab arrives as ISO_Left_Tab; a letter with Shift as its capital.
                let kv = if e.keyval() == k::ISO_Left_Tab { k::Tab } else { e.keyval().to_lower() };
                match shortcuts.iter().find(|(_, key, mods)| *kv == *key && state == *mods) {
                    Some((name, _, _)) => {
                        let _ = p.send_event(UserEvent::Shortcut { window: id, key: name.clone() });
                        gtk::glib::Propagation::Stop
                    }
                    None => gtk::glib::Propagation::Proceed,
                }
            });
        }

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
        let builder = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(&url)
            .with_initialization_script(bridge)
            .with_devtools(self.dev || browser)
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
            });
        let vbox = window.default_vbox().ok_or_else(|| anyhow!("the window has no room for a page"))?;
        let webview = builder.build_gtk(vbox).context("the page")?;
        {
            use webkit2gtk::{WebContextExt, WebViewExt};
            use wry::WebViewExtUnix;
            watch_page(&webview.webview());
            if self.webkit.is_none() {
                let ctx = webview.webview().context();
                if let Some(c) = &ctx {
                    c.set_favicon_database_directory(Some(&self.favicons.to_string_lossy()));
                }
                self.webkit = ctx;
            }
        }
        let views = bar.map(|h| {
            use wry::WebViewExtUnix;
            give_bar(&vbox, &webview.webview(), &label, h)
        });
        {
            use webkit2gtk::{LoadEvent, WebViewExt};
            use wry::WebViewExtUnix;
            let p = self.proxy.clone();
            let origin = self.origin.clone();
            webview.webview().connect_load_changed(move |v, e| {
                // The app's windows stay on the app. A link or script going to another site opens in the person's
                // browser; a server redirect off the app (an open redirect, say a path a widget or --page asked for)
                // is only stopped. Browser windows were opened on another site on purpose and are left alone.
                if !browser && matches!(e, LoadEvent::Started | LoadEvent::Redirected) {
                    let to = v.uri().map(|u| u.to_string()).unwrap_or_default();
                    if !stays_in_app(&to, &origin) {
                        v.stop_loading();
                        if e == LoadEvent::Started {
                            open_outside(&to);
                        }
                        return;
                    }
                }
                if e == LoadEvent::Committed {
                    let _ = p.send_event(UserEvent::Ready { window: id });
                }
            });
            let p = self.proxy.clone();
            gtk::glib::timeout_add_local_once(SHOW_ANYWAY, move || {
                let _ = p.send_event(UserEvent::Ready { window: id });
            });
        }
        if !browser {
            rejoin_on_lost_token(&webview, self.server.first_url("/"), self.origin.clone());
        }
        if cfg.third_party_cookies {
            allow_third_party_cookies(&webview);
        }
        self.windows.insert(id, Win { window, webview, label: label.clone(), desktop, browser, key, waiting: true, shortcuts, focus_when_shown: false, layer: layer.to_string(), views });
        Ok(label)
    }

    /// A view (`args.view`): the window it's in (its label), its stack and the view.
    fn view(&self, args: &Value) -> Result<(String, gtk::Stack, webkit2gtk::WebView)> {
        use gtk::glib::prelude::Cast;
        use gtk::prelude::{ContainerExt, WidgetExt};
        let id = args.get("view").and_then(Value::as_str).ok_or_else(|| anyhow!("which view? (view)"))?;
        for w in self.windows.values() {
            if let Some(stack) = &w.views {
                for c in stack.children() {
                    if c.widget_name() == id {
                        if let Ok(v) = c.downcast::<webkit2gtk::WebView>() {
                            return Ok((w.label.clone(), stack.clone(), v));
                        }
                    }
                }
            }
        }
        bail!("there's no view \"{id}\"")
    }

    /// The window a view goes into (`args.label`, else the caller's): its label and stack; a window without a bar has
    /// no room for views.
    fn views_of(&self, args: &Value, from: Option<WindowId>) -> Result<(String, gtk::Stack)> {
        let w = self.target(args, from)?;
        match &w.views {
            Some(s) => Ok((w.label.clone(), s.clone())),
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
                self.windows.values().map(|w| json!({"label": w.label, "title": w.window.title(), "url": w.webview.url().unwrap_or_default(), "desktop": w.desktop, "browser": w.browser, "views": w.views.as_ref().map(|s| gtk::prelude::ContainerExt::children(s).len()).unwrap_or(0)})).collect::<Vec<_>>()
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
                use gtk::prelude::WidgetExt;
                use wry::WebViewExtUnix;
                let h = args.get("height").and_then(Value::as_f64).filter(|h| (0.0..=4000.0).contains(h)).ok_or_else(|| anyhow!("height?"))?;
                let id = self.target(args, from)?.window.id();
                let w = self.windows.get_mut(&id).ok_or_else(|| anyhow!("there's no window"))?;
                let page = w.webview.webview();
                if w.views.is_none() {
                    // A window opened without a bar (an app's first window) becomes one: its page shrinks to the
                    // bar and a stack for views takes the rest.
                    if h < 1.0 {
                        bail!("the window \"{}\" has no bar", w.label);
                    }
                    let vbox = gtk::prelude::WidgetExt::parent(&page).and_then(|p| gtk::prelude::Cast::downcast::<gtk::Box>(p).ok()).ok_or_else(|| anyhow!("the window's page isn't in a box"))?;
                    w.views = Some(give_bar(&vbox, &page, &w.label, h));
                } else {
                    let stack = w.views.clone().ok_or_else(|| anyhow!("there's no window"))?;
                    let bar = bar_of(&stack).ok_or_else(|| anyhow!("the window \"{}\" has no bar", w.label))?;
                    if h < 1.0 {
                        bar.set_visible(false);
                    } else {
                        bar.set_size_request(-1, h.round() as i32);
                        bar.set_visible(true);
                    }
                }
                Value::Null
            }
            // The key combinations a window's page hears about from now on (`window.shortcut`), replacing the list it
            // was opened with: [] = none. For a window the launcher opened (the app's first).
            "window.setShortcuts" => {
                let list = parse_shortcuts(args.get("shortcuts"))?;
                let w = self.target(args, from)?;
                *w.shortcuts.borrow_mut() = list;
                Value::Null
            }
            // A view: a web page of any site under the bar, hidden until shown ({show: false} = a background tab).
            "view.open" => {
                use gtk::prelude::{StackExt, WidgetExt};
                use webkit2gtk::WebViewExt;
                let url = s("url").ok_or_else(|| anyhow!("which page? (url)"))?;
                if !view_url(&url) {
                    bail!("a view shows a web page: \"{url}\" isn't an http(s) address");
                }
                let (_, stack) = self.views_of(args, from)?;
                let context = self.webkit.as_ref().ok_or_else(|| anyhow!("no window has loaded yet"))?;
                let view = new_view(&self.proxy, self.dev, &stack, Some(context), None);
                view.load_uri(&url);
                if args.get("show").and_then(Value::as_bool).unwrap_or(true) {
                    stack.set_visible_child(&view);
                    view.grab_focus();
                }
                json!(view.widget_name().to_string())
            }
            "view.show" => {
                use gtk::prelude::{StackExt, WidgetExt};
                let (_, stack, v) = self.view(args)?;
                stack.set_visible_child(&v);
                v.grab_focus();
                Value::Null
            }
            "view.close" => {
                let (_, _, v) = self.view(args)?;
                drop_view(&v);
                Value::Null
            }
            "view.load" => {
                use webkit2gtk::WebViewExt;
                let url = s("url").ok_or_else(|| anyhow!("which page? (url)"))?;
                if !view_url(&url) {
                    bail!("a view shows a web page: \"{url}\" isn't an http(s) address");
                }
                self.view(args)?.2.load_uri(&url);
                Value::Null
            }
            "view.back" => {
                webkit2gtk::WebViewExt::go_back(&self.view(args)?.2);
                Value::Null
            }
            "view.forward" => {
                webkit2gtk::WebViewExt::go_forward(&self.view(args)?.2);
                Value::Null
            }
            "view.reload" => {
                webkit2gtk::WebViewExt::reload(&self.view(args)?.2);
                Value::Null
            }
            "view.stop" => {
                webkit2gtk::WebViewExt::stop_loading(&self.view(args)?.2);
                Value::Null
            }
            // The page's zoom (1 = as it is), kept while the view lives.
            "view.zoom" => {
                let z = args.get("zoom").and_then(Value::as_f64).filter(|z| (0.25..=5.0).contains(z)).ok_or_else(|| anyhow!("zoom is between 0.25 and 5"))?;
                webkit2gtk::WebViewExt::set_zoom_level(&self.view(args)?.2, z);
                Value::Null
            }
            // The view goes to another window with a bar (`label`), as a tab there, shown unless {show: false}: a
            // page the bar decided belongs in a window of its own.
            "view.move" => {
                use gtk::prelude::{ContainerExt, StackExt, WidgetExt};
                let (_, stack, v) = self.view(args)?;
                let label = s("label").ok_or_else(|| anyhow!("to which window? (label)"))?;
                let (_, to) = self.views_of(&json!({"label": label}), None)?;
                if to != stack {
                    let name = v.widget_name().to_string();
                    stack.remove(&v);
                    to.add_named(&v, &name);
                    v.show();
                }
                if args.get("show").and_then(Value::as_bool).unwrap_or(true) {
                    to.set_visible_child(&v);
                }
                Value::Null
            }
            // Every view of a window (`label`, else the caller's), or of every window without one: what a tab strip shows.
            "view.list" => {
                use gtk::glib::prelude::Cast;
                use gtk::prelude::ContainerExt;
                let mut list = Vec::new();
                let only = s("label");
                let wins: Vec<&Win> = if only.is_some() || from.is_some() {
                    vec![self.target(args, from)?]
                } else {
                    self.windows.values().collect()
                };
                for w in wins {
                    if let Some(stack) = &w.views {
                        for c in stack.children() {
                            if let Ok(v) = c.downcast::<webkit2gtk::WebView>() {
                                list.push(view_json(&v, stack, &w.label));
                            }
                        }
                    }
                }
                Value::Array(list)
            }
            "view.devtools" => {
                use webkit2gtk::{WebInspectorExt, WebViewExt};
                if !self.dev {
                    bail!("the inspector is only there while developing (phpxe-desktop run)");
                }
                if let Some(i) = self.view(args)?.2.inspector() {
                    i.show();
                }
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
                let action = if args.get("directory").and_then(Value::as_bool).unwrap_or(false) {
                    gtk::FileChooserAction::SelectFolder
                } else {
                    gtk::FileChooserAction::Open
                };
                json!(self.file_dialog(args, from, action, multiple))
            }
            "dialog.save" => json!(self.file_dialog(args, from, gtk::FileChooserAction::Save, false).into_iter().next()),
            "dialog.message" => {
                let kind = match s("kind").as_deref() {
                    Some("warning") => gtk::MessageType::Warning,
                    Some("error") => gtk::MessageType::Error,
                    _ => gtk::MessageType::Info,
                };
                let buttons = match s("buttons").as_deref() {
                    Some("okcancel") => gtk::ButtonsType::OkCancel,
                    Some("yesno") => gtk::ButtonsType::YesNo,
                    _ => gtk::ButtonsType::Ok,
                };
                let parent = self.target(args, from).ok().map(|w| w.window.gtk_window().clone());
                let title = s("title").unwrap_or_else(|| self.m.name.clone());
                json!(message_box(parent.as_ref(), &title, &s("message").unwrap_or_default(), kind, buttons))
            }
            "notify" => {
                let mut n = notify_rust::Notification::new();
                n.summary(&s("title").unwrap_or_else(|| self.m.name.clone())).body(&s("body").unwrap_or_default()).appname(&self.m.name);
                // Desktops name and group a notification by its app's .desktop file once there is one: a profile's own
                // entry (<id>.<profile>.desktop, written by the app) when it has one, else the app's.
                let own = self.profile.is_some() && dirs::data_dir().is_some_and(|d| d.join("applications").join(format!("{}.desktop", self.class)).is_file());
                if own {
                    n.hint(notify_rust::Hint::DesktopEntry(self.class.clone()));
                } else if crate::install::installed(&self.m).is_some() {
                    n.hint(notify_rust::Hint::DesktopEntry(self.m.id.clone()));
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

    /// A file chooser on the UI thread (the one tao runs GTK on), modal to the window that asked. FileChooserNative
    /// uses the desktop's own picker through the portal where there is one. Cancelled = no paths.
    fn file_dialog(&self, args: &Value, from: Option<WindowId>, action: gtk::FileChooserAction, multiple: bool) -> Vec<PathBuf> {
        use gtk::prelude::*;
        let s = |k: &str| args.get(k).and_then(Value::as_str);
        let parent = self.target(args, from).ok().map(|w| w.window.gtk_window().clone());
        let (title, accept) = match action {
            gtk::FileChooserAction::Save => ("Save", "_Save"),
            gtk::FileChooserAction::SelectFolder => (if multiple { "Choose folders" } else { "Choose a folder" }, "_Choose"),
            _ => (if multiple { "Open files" } else { "Open a file" }, "_Open"),
        };
        let d = gtk::FileChooserNative::new(Some(s("title").unwrap_or(title)), parent.as_ref(), action, Some(accept), Some("_Cancel"));
        d.set_modal(true);
        d.set_select_multiple(multiple);
        if let Some(p) = s("path") {
            let p = Path::new(p);
            if p.is_dir() {
                d.set_current_folder(p);
            } else if p.is_file() && action != gtk::FileChooserAction::Save {
                d.set_filename(p);
            } else if let Some(dir) = p.parent().filter(|d| d.is_dir()) {
                d.set_current_folder(dir);
            }
        }
        if action == gtk::FileChooserAction::Save {
            d.set_do_overwrite_confirmation(true);
            if let Some(name) = s("name") {
                d.set_current_name(name);
            }
        }
        let filters: Vec<&Value> = args.get("filters").and_then(Value::as_array).into_iter().flatten().collect();
        for f in &filters {
            let ext: Vec<&str> = f.get("extensions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            if ext.is_empty() {
                continue;
            }
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&format!("{} ({})", f.get("name").and_then(Value::as_str).unwrap_or("Files"), ext.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(", "))));
            for e in &ext {
                // GTK's patterns care about case; file names often don't (.JPG).
                filter.add_pattern(&format!("*.{e}"));
                if e.to_lowercase() != e.to_uppercase() {
                    filter.add_pattern(&format!("*.{}", e.to_lowercase()));
                    filter.add_pattern(&format!("*.{}", e.to_uppercase()));
                }
            }
            d.add_filter(filter);
        }
        if !filters.is_empty() && action != gtk::FileChooserAction::SelectFolder {
            let all = gtk::FileFilter::new();
            all.set_name(Some("All files"));
            all.add_pattern("*");
            d.add_filter(all);
        }
        let picked = if d.run() == gtk::ResponseType::Accept { d.filenames() } else { vec![] };
        d.destroy();
        picked
    }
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

// region Views

/// A window's shortcuts (name, key, modifiers), shared with its key-press handler so `window.setShortcuts` can replace them.
type Shortcuts = std::rc::Rc<std::cell::RefCell<Vec<(String, u32, gtk::gdk::ModifierType)>>>;

/// Key combinations a page wants told about (`window.shortcut`) whichever part of the window has the keyboard, a view
/// (another site's page) included: ["ctrl+t", "ctrl+shift+tab", "alt+left", "f5"].
fn parse_shortcuts(list: Option<&Value>) -> Result<Vec<(String, u32, gtk::gdk::ModifierType)>> {
    let mut shortcuts = Vec::new();
    for sc in list.and_then(Value::as_array).into_iter().flatten() {
        let name = sc.as_str().ok_or_else(|| anyhow!("a shortcut is a string like \"ctrl+t\""))?;
        let (key, mods) = accelerator(name).map(|a| gtk::accelerator_parse(&a)).unwrap_or((0, gtk::gdk::ModifierType::empty()));
        if key == 0 {
            bail!("\"{name}\" isn't a shortcut (like \"ctrl+t\", \"ctrl+shift+tab\", \"alt+left\" or \"f5\")");
        }
        shortcuts.push((name.to_string(), key, mods));
    }
    Ok(shortcuts)
}

/// Makes a window's page its bar (`h` pixels at the top of `vbox`) and adds the stack its views go in, named after
/// the window's label (how `tell` finds the window again).
fn give_bar(vbox: &gtk::Box, page: &webkit2gtk::WebView, label: &str, h: f64) -> gtk::Stack {
    use gtk::prelude::{BoxExt, ContainerExt, ScrolledWindowExt, WidgetExt};
    // The page can't be packed as it is: WebKit's view reports the height it has as its natural height, and a box
    // gives a child its natural height whenever there's room, so a page that once filled the window (an app's first
    // window; any window, once maximised) would take the room back from the views. A scrolled window with external
    // policy ignores its child's natural size: its own size request is the bar's height and that's what the page gets.
    let bar = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    bar.set_policy(gtk::PolicyType::External, gtk::PolicyType::External);
    bar.set_shadow_type(gtk::ShadowType::None);
    bar.set_widget_name("bar");
    bar.set_hexpand(true);
    bar.set_vexpand(false);
    bar.set_size_request(-1, h.round() as i32);
    vbox.remove(page);
    bar.add(page);
    page.set_visible(true);
    vbox.pack_start(&bar, false, true, 0);
    vbox.reorder_child(&bar, 0);
    bar.show();
    let stack = gtk::Stack::new();
    stack.set_widget_name(label);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    vbox.pack_start(&stack, true, true, 0);
    stack.show();
    stack
}

/// Views are numbered across the app ("view-1", "view-2", …); the number is the view's widget name.
static NEXT_VIEW: AtomicU32 = AtomicU32::new(1);

/// A new view in `stack` (a window's tabs), hidden until shown: made in `context` (`view.open`, a middle click), or
/// related to the view whose page asked for a window (`window.open`, `target=_blank`), so the new page keeps its
/// `opener` (a sign-in pop-up answers the page that opened it). Its page gets no bridge: it's another site.
fn new_view(proxy: &EventLoopProxy<UserEvent>, dev: bool, stack: &gtk::Stack, context: Option<&webkit2gtk::WebContext>, related: Option<&webkit2gtk::WebView>) -> webkit2gtk::WebView {
    use gtk::prelude::{StackExt, WidgetExt};
    use webkit2gtk::{SettingsExt, WebViewExt};
    let id = format!("view-{}", NEXT_VIEW.fetch_add(1, Ordering::Relaxed));
    let mut b = webkit2gtk::WebView::builder();
    if let Some(r) = related {
        b = b.related_view(r);
    } else if let Some(c) = context {
        b = b.web_context(c);
    }
    let view = b.build();
    if let Some(s) = WebViewExt::settings(&view) {
        s.set_enable_developer_extras(dev);
        s.set_javascript_can_access_clipboard(true);
        s.set_enable_back_forward_navigation_gestures(true);
        s.set_enable_media_stream(true);
        s.set_enable_webgl(true);
    }
    view.set_widget_name(&id);
    stack.add_named(&view, &id);
    view.show();
    watch_page(&view);
    wire_view(proxy, dev, &view, id);
    view
}

/// The stack (a window's tabs) a view is in, named after its window.
fn stack_of(v: &webkit2gtk::WebView) -> Option<gtk::Stack> {
    use gtk::glib::prelude::Cast;
    use gtk::prelude::WidgetExt;
    v.parent()?.downcast::<gtk::Stack>().ok()
}

/// The bar above a stack of views: the scrolled window holding the bar page (`give_bar`).
fn bar_of(stack: &gtk::Stack) -> Option<gtk::Widget> {
    use gtk::glib::prelude::Cast;
    use gtk::prelude::{ContainerExt, WidgetExt};
    stack.parent()?.downcast::<gtk::Box>().ok()?.children().into_iter().next()
}

/// Tells the bar page of the view's window (`view.*` events).
fn tell(proxy: &EventLoopProxy<UserEvent>, v: &webkit2gtk::WebView, name: &'static str, data: Value) {
    use gtk::prelude::WidgetExt;
    if let Some(stack) = stack_of(v) {
        let _ = proxy.send_event(UserEvent::View { label: stack.widget_name().to_string(), name, data });
    }
}

/// Takes a view out of its window and destroys it.
fn drop_view(v: &webkit2gtk::WebView) {
    use gtk::prelude::{ContainerExt, WidgetExtManual};
    if let Some(stack) = stack_of(v) {
        stack.remove(v);
    }
    unsafe {
        v.destroy();
    }
}

/// A view as `view.list` shows it.
fn view_json(v: &webkit2gtk::WebView, stack: &gtk::Stack, window: &str) -> Value {
    use gtk::glib::prelude::Cast;
    use gtk::prelude::{StackExt, WidgetExt};
    use webkit2gtk::WebViewExt;
    json!({
        "view": v.widget_name().to_string(), "window": window,
        "url": v.uri().map(|u| u.to_string()).unwrap_or_default(), "title": v.title().map(|t| t.to_string()).unwrap_or_default(),
        "loading": v.is_loading(), "progress": v.estimated_load_progress(),
        "canGoBack": v.can_go_back(), "canGoForward": v.can_go_forward(),
        "shown": stack.visible_child().as_ref() == Some(v.upcast_ref::<gtk::Widget>()),
    })
}

/// What the bar page hears from a view: its title, address, loading and icon (a tab strip), full screen (the bar
/// goes with it), the page closing itself, and a new window asked for (`view.newWindow`: a view made for it, hidden,
/// which the page shows as a tab, moves to another window or closes).
fn wire_view(proxy: &EventLoopProxy<UserEvent>, dev: bool, view: &webkit2gtk::WebView, id: String) {
    use gtk::glib::prelude::Cast;
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{FaviconDatabaseExt, LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt, NavigationType, PolicyDecisionExt, PolicyDecisionType, URIRequestExt, WebContextExt, WebViewExt};
    let text = |s: Option<gtk::glib::GString>| s.map(|s| s.to_string()).unwrap_or_default();
    let address = move |v: &webkit2gtk::WebView, id: &str| json!({"view": id, "url": text(v.uri()), "canGoBack": v.can_go_back(), "canGoForward": v.can_go_forward()});
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_title_notify(move |v| tell(&p, v, "view.title", json!({"view": i, "title": text(v.title())})));
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_uri_notify(move |v| tell(&p, v, "view.url", address(v, &i)));
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_load_changed(move |v, e| {
            if matches!(e, LoadEvent::Committed | LoadEvent::Finished) {
                tell(&p, v, "view.url", address(v, &i));
            }
        });
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_is_loading_notify(move |v| tell(&p, v, "view.loading", json!({"view": i, "loading": v.is_loading(), "progress": v.estimated_load_progress()})));
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_estimated_load_progress_notify(move |v| tell(&p, v, "view.loading", json!({"view": i, "loading": v.is_loading(), "progress": v.estimated_load_progress()})));
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_favicon_notify(move |v| {
            let icon = v.uri().and_then(|u| v.context()?.favicon_database()?.favicon_uri(&u)).map(|u| u.to_string());
            tell(&p, v, "view.icon", json!({"view": i, "icon": icon}));
        });
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_enter_fullscreen(move |v| {
            if let Some(bar) = stack_of(v).and_then(|s| bar_of(&s)).filter(|b| b.is_visible()) {
                bar.set_visible(false);
                bar.set_widget_name("bar-fullscreen"); // so leaving shows it again only if full screen hid it
            }
            tell(&p, v, "view.fullscreen", json!({"view": i, "on": true}));
            false
        });
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_leave_fullscreen(move |v| {
            if let Some(bar) = stack_of(v).and_then(|s| bar_of(&s)).filter(|b| b.widget_name() == "bar-fullscreen") {
                bar.set_widget_name("bar");
                bar.set_visible(true);
            }
            tell(&p, v, "view.fullscreen", json!({"view": i, "on": false}));
            false
        });
    }
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_close(move |v| {
            tell(&p, v, "view.closed", json!({"view": i}));
            drop_view(v);
        });
    }
    // The side buttons of a mouse go back and forward.
    view.connect_button_press_event(|v, e| {
        match e.button() {
            8 => v.go_back(),
            9 => v.go_forward(),
            _ => return gtk::glib::Propagation::Proceed,
        }
        gtk::glib::Propagation::Stop
    });
    {
        let (p, i) = (proxy.clone(), id.clone());
        view.connect_create(move |v, action| {
            let stack = stack_of(v)?;
            let url = action.request().and_then(|r| r.uri()).map(|u| u.to_string()).unwrap_or_default();
            let new = new_view(&p, dev, &stack, None, Some(v));
            tell(&p, v, "view.newWindow", json!({"view": i, "url": url, "new": new.widget_name().to_string(), "kind": "popup"}));
            Some(new.upcast::<gtk::Widget>())
        });
    }
    // A middle click (or Ctrl+click) on a link asks for a new window too: the link's page, in a view of its own.
    {
        let (p, i) = (proxy.clone(), id);
        view.connect_decide_policy(move |v, decision, kind| {
            if kind != PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(d) = decision.downcast_ref::<NavigationPolicyDecision>() else { return false };
            let Some(a) = d.navigation_action() else { return false };
            let ctrl = a.modifiers() & gtk::gdk::ModifierType::CONTROL_MASK.bits() != 0;
            let aside = a.mouse_button() == 2 || (a.mouse_button() == 1 && ctrl);
            if a.navigation_type() != NavigationType::LinkClicked || !aside {
                return false;
            }
            let Some(url) = a.request().and_then(|r| r.uri()).map(|u| u.to_string()) else { return false };
            let Some(stack) = stack_of(v) else { return false };
            d.ignore();
            let new = new_view(&p, dev, &stack, v.context().as_ref(), None);
            new.load_uri(&url);
            tell(&p, v, "view.newWindow", json!({"view": i, "url": url, "new": new.widget_name().to_string(), "kind": "link"}));
            true
        });
    }
}

/// "ctrl+shift+tab" → "<Control><Shift>Tab", what GTK parses; None for anything that isn't one key with modifiers.
fn accelerator(shortcut: &str) -> Option<String> {
    let mut mods = String::new();
    let mut key: Option<String> = None;
    for part in shortcut.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.push_str("<Control>"),
            "shift" => mods.push_str("<Shift>"),
            "alt" => mods.push_str("<Alt>"),
            "super" | "meta" | "cmd" | "win" => mods.push_str("<Super>"),
            k => {
                if key.is_some() {
                    return None;
                }
                key = Some(key_name(k)?);
            }
        }
    }
    Some(format!("{mods}{}", key?))
}

/// A key as a shortcut names it → GDK's name for it.
fn key_name(k: &str) -> Option<String> {
    let name = match k {
        "tab" => "Tab",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "escape" | "esc" => "Escape",
        "enter" | "return" => "Return",
        "space" => "space",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Page_Up",
        "pagedown" => "Page_Down",
        "plus" => "plus",
        "minus" => "minus",
        "equal" | "equals" => "equal",
        "comma" => "comma",
        "period" => "period",
        "slash" => "slash",
        "backslash" => "backslash",
        "grave" | "backquote" => "grave",
        "bracketleft" => "bracketleft",
        "bracketright" => "bracketright",
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => return Some(k.to_string()),
        k if k.len() >= 2 && k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => return Some(k.to_ascii_uppercase()),
        _ => return None,
    };
    Some(name.to_string())
}

// endregion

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
    let abs = std::fs::canonicalize(file).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| file.to_string());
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

#[cfg(test)]
mod tests {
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
    fn shortcuts_become_gtk_accelerators() {
        assert_eq!(accelerator("ctrl+t").as_deref(), Some("<Control>t"));
        assert_eq!(accelerator("Ctrl+Shift+Tab").as_deref(), Some("<Control><Shift>Tab"));
        assert_eq!(accelerator("alt+left").as_deref(), Some("<Alt>Left"));
        assert_eq!(accelerator("f5").as_deref(), Some("F5"));
        assert_eq!(accelerator("ctrl+1").as_deref(), Some("<Control>1"));
        assert_eq!(accelerator("ctrl+plus").as_deref(), Some("<Control>plus"));
        assert_eq!(accelerator("super+pagedown").as_deref(), Some("<Super>Page_Down"));
        assert_eq!(accelerator("ctrl"), None, "no key");
        assert_eq!(accelerator("ctrl+t+u"), None, "two keys");
        assert_eq!(accelerator("ctrl+"), None, "nothing after +");
        assert_eq!(accelerator("f99"), None);
        assert_eq!(accelerator("ctrl+ab"), None, "not a key");
    }
}

// region Control socket

/// The socket PHP (and a second start of the app) talks through: only this user can open it (0600), and every
/// command but "app.activate" (a second start) and "app.quit" (`phpxe-desktop stop`, xe-control's Stop) needs the
/// run's token: those two do what the user's own desktop can do anyway, show the app or end it.
pub fn control_listener(path: &Path) -> Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    let l = UnixListener::bind(path).with_context(|| format!("can't open {}", path.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

fn control_thread(listener: UnixListener, token: String, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (token, proxy) = (token.clone(), proxy.clone());
            std::thread::spawn(move || {
                let _ = serve(conn, &token, &proxy);
            });
        }
    });
}

fn serve(conn: UnixStream, token: &str, proxy: &EventLoopProxy<UserEvent>) -> Result<()> {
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
    let Ok(mut conn) = UnixStream::connect(path) else { return false };
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    let files: Vec<String> = args.iter().map(|a| if a.starts_with('-') { a.clone() } else { std::fs::canonicalize(a).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| a.clone()) }).collect();
    if conn.write_all(format!("{}\n", json!({"cmd": "app.activate", "args": {"args": files}})).as_bytes()).is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).is_ok() && !line.is_empty()
}

// endregion


/// How long a page may take to answer the window's check (a trivial script, sent every `CHECK_EVERY`) before its
/// process is restarted. A page busy that long is stuck as far as anyone using it can tell.
const HUNG_FOR: Duration = Duration::from_secs(15);
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// WebKitGTK accepts cookies only from the page's own site by default: a player from another site, framed in the app,
/// then loses the cookie its video address is tied to. Manifest `window.thirdPartyCookies` turns that off.
fn allow_third_party_cookies(webview: &WebView) {
    use webkit2gtk::{CookieAcceptPolicy, CookieManagerExt, WebViewExt, WebsiteDataManagerExt};
    use wry::WebViewExtUnix;
    if let Some(cookies) = webview.webview().website_data_manager().and_then(|m| m.cookie_manager()) {
        cookies.set_accept_policy(CookieAcceptPolicy::Always);
    }
}

/// A window whose page hasn't committed by then (a slow first answer, an error) is shown all the same.
const SHOW_ANYWAY: Duration = Duration::from_secs(3);
/// How long an app started at login waits for the panel's tray before showing its window (minimised) instead.
const TRAY_WAIT: Duration = Duration::from_secs(30);

/// `TRAY_WAIT`, or PHPXE_TRAY_WAIT seconds (tests).
fn tray_wait_for() -> Duration {
    std::env::var("PHPXE_TRAY_WAIT").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs).unwrap_or(TRAY_WAIT)
}

/// Keeps a window below or above the others. Asked for while the window is being shown, the layer can reach the
/// window manager before it manages the window and be lost (openbox): it's asked again once it has had time to.
fn keep_layer(window: &Window, layer: &str) {
    if layer == "normal" {
        return;
    }
    use gtk::prelude::GtkWindowExt;
    let below = layer == "below";
    let w = window.gtk_window().clone();
    let again = move || {
        if below {
            w.set_keep_below(true);
        } else {
            w.set_keep_above(true);
        }
    };
    again();
    gtk::glib::timeout_add_local_once(Duration::from_millis(400), again);
}

/// A window that asks its app without the token cookie (a reload or a restarted page process before the cookie was
/// kept, as on a slow first start after boot) gets the router's 403, marked `X-Phpxe-Token: missing`. The window
/// then loads the same address again through the token, at most once every few seconds (never a loop).
fn rejoin_on_lost_token(webview: &WebView, first_root: String, origin: String) {
    use std::cell::Cell;
    use std::rc::Rc;
    use webkit2gtk::{PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt, URIResponseExt, WebViewExt};
    use wry::WebViewExtUnix;
    use gtk::glib::prelude::Cast;
    // first_root = "<origin>/?__phpxe=<token>": the token part is what's added to any path.
    let token = first_root.split("__phpxe=").nth(1).unwrap_or("").to_string();
    let last: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    webview.webview().connect_decide_policy(move |v, decision, kind| {
        if kind != PolicyDecisionType::Response {
            return false;
        }
        let Some(d) = decision.downcast_ref::<ResponsePolicyDecision>() else { return false };
        let Some(r) = d.response() else { return false };
        let missing = r.http_headers().and_then(|h| h.one("X-Phpxe-Token")).map(|v| v == "missing").unwrap_or(false);
        let uri = r.uri().map(|u| u.to_string()).unwrap_or_default();
        // Only the window's own page (a frame's 403 isn't the window's address).
        let own = v.uri().map(|u| u.to_string()) == Some(uri.clone());
        if !missing || !own || r.status_code() != 403 || !uri.starts_with(&origin) || uri.contains("__phpxe=") || token.is_empty() {
            return false;
        }
        if last.get().is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return false;
        }
        last.set(Some(Instant::now()));
        let path = &uri[origin.len()..];
        let (path, fragment) = path.split_once('#').map_or((path, String::new()), |(p, f)| (p, format!("#{f}")));
        let path = if path.is_empty() { "/" } else { path };
        let sep = if path.contains('?') { '&' } else { '?' };
        d.ignore();
        v.load_uri(&format!("{origin}{path}{sep}__phpxe={token}{fragment}"));
        true
    });
}

/// Where the launcher's own output goes for an installed app (`keep_log`); none while developing or on a terminal.
static LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// An installed app's output (the launcher's notes, WebKit's and GStreamer's messages, a panic) would be lost: the
/// menu, and apps that start others (xe-web's site windows), give it no terminal. Each of stdout and stderr that
/// isn't a terminal goes to `path` instead (appended; turned over past 2 MB like php.log), after a line saying what
/// started, so a window that died leaves its last words there. On a terminal nothing changes.
pub fn keep_log(path: &Path, what: &str) {
    use std::io::Write;
    use std::os::unix::io::AsRawFd;
    let not_tty: Vec<i32> = [1, 2].into_iter().filter(|&fd| unsafe { libc::isatty(fd) } == 0).collect();
    if not_tty.is_empty() {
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
    for fd in not_tty {
        unsafe {
            libc::dup2(f.as_raw_fd(), fd);
        }
    }
    let _ = LOG_FILE.set(path.to_path_buf());
}

/// A crash of the window process itself (a segmentation fault inside WebKit, a graphics driver or GStreamer) said
/// nothing: a shell printed "Segmentation fault" at best, the menu nothing at all. The fatal signals get a handler
/// that writes which signal and the stack (each frame's library and offset: enough to tell WebKit from a driver
/// from GStreamer) to stderr (the terminal, or launcher.log), then lets the signal end the process as before, core
/// dump included (`SA_RESETHAND`: a second fault inside the handler ends it too).
pub fn crash_notes() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        for sig in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT] {
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = crashed as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESETHAND | libc::SA_NODEFER;
            libc::sigemptyset(&mut a.sa_mask);
            libc::sigaction(sig, &a, std::ptr::null_mut());
        }
    }
}

/// The handler: only write(2) and glibc's backtrace, which need no allocation.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
extern "C" fn crashed(sig: libc::c_int, _: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let name: &[u8] = match sig {
        libc::SIGSEGV => b"segmentation fault",
        libc::SIGBUS => b"bus error",
        libc::SIGILL => b"illegal instruction",
        libc::SIGFPE => b"arithmetic error",
        libc::SIGABRT => b"abort",
        _ => b"fatal signal",
    };
    let digits = [b'0' + ((sig / 10) % 10) as u8, b'0' + (sig % 10) as u8];
    unsafe {
        let out = |b: &[u8]| {
            libc::write(2, b.as_ptr() as *const libc::c_void, b.len());
        };
        out(b"\n---- the window process crashed: ");
        out(name);
        out(b" (signal ");
        out(if sig >= 10 { &digits[..] } else { &digits[1..] });
        out(b"); the stack, newest first:\n");
        let mut frames = [std::ptr::null_mut::<libc::c_void>(); 64];
        let n = libc::backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int);
        libc::backtrace_symbols_fd(frames.as_ptr(), n, 2);
        out(b"---- the process ends now\n");
        libc::raise(sig);
    }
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
struct Crashes(Vec<Instant>);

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
fn crash_page(url: &str, why: &str, log: Option<&Path>) -> String {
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

/// A page whose process hangs (a media decoder that locked up, a script that never returns) or crashes would leave a
/// dead window. The window asks the page for a trivial answer every `CHECK_EVERY` (WebKit itself only notices a hang
/// when it sends the page input); no answer for `HUNG_FOR`, or WebKit saying it stopped responding for that long =
/// its process is ended; ended or crashed = the same address is loaded again in a new one, so the app comes back where
/// it was. A process that ends three times within a minute isn't started again (`Crashes`): the view shows
/// `crash_page` instead, since a page that crashes on arrival (a video the decoder can't take) would only loop.
fn watch_page(view: &webkit2gtk::WebView) {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use gtk::glib::clone::Downgrade;
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt};
    let view = view.clone();
    let restart = |v: &webkit2gtk::WebView, why: &str| {
        eprintln!("the page {why}: restarting it");
        v.terminate_web_process();
    };
    view.connect_is_web_process_responsive_notify(move |v| {
        if v.is_web_process_responsive() {
            return;
        }
        let v = v.clone();
        gtk::glib::timeout_add_local_once(HUNG_FOR, move || {
            if !v.is_web_process_responsive() {
                restart(&v, "stopped responding");
            }
        });
    });
    // When the check now waiting was sent (None = none waiting).
    let asked: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let weak = view.downgrade();
    gtk::glib::timeout_add_local(CHECK_EVERY, move || {
        let Some(v) = weak.upgrade() else { return gtk::glib::ControlFlow::Break };
        match asked.get() {
            Some(at) if at.elapsed() >= HUNG_FOR => {
                asked.set(None);
                restart(&v, "didn't answer for 15 seconds");
            }
            Some(_) => {}
            None if !v.is_loading() => {
                asked.set(Some(Instant::now()));
                let a = asked.clone();
                v.run_javascript("0", None::<&gtk::gio::Cancellable>, move |_| a.set(None));
            }
            None => {}
        }
        gtk::glib::ControlFlow::Continue
    });
    let crashes: Rc<RefCell<Crashes>> = Rc::default();
    view.connect_web_process_terminated(move |v, why| {
        let what = match why {
            WebProcessTerminationReason::Crashed => "crashed",
            WebProcessTerminationReason::ExceededMemoryLimit => "ran out of memory",
            WebProcessTerminationReason::TerminatedByApi => "was restarted",
            _ => "ended",
        };
        let url = v.uri().map(|u| u.to_string()).unwrap_or_default();
        if crashes.borrow_mut().too_many(Instant::now()) {
            eprintln!("the page's process {what} at {url}: the third time in a minute, so it's left stopped");
            v.load_alternate_html(&crash_page(&url, what, LOG_FILE.get().map(|p| p.as_path())), &url, Some(&url));
            return;
        }
        eprintln!("the page's process {what} at {url}: loading it again");
        v.reload();
    });
}
