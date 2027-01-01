//! The windows on Linux: WebKitGTK, through wry's GTK build and the webkit2gtk crate for what wry doesn't wrap (the
//! page's own process, favicons, policy decisions). `app/win.rs` is the same interface over WebView2; `app/mod.rs`
//! only talks to this interface (`ui`), never to GTK itself.

use super::{Buttons, CHECK_EVERY, Crashes, FileKind, HUNG_FOR, LOG_FILE, MsgKind, UserEvent, crash_page, open_outside, split_shortcut, stays_in_app};
use crate::manifest::Manifest;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tao::event_loop::{EventLoopBuilder, EventLoopProxy};
use tao::platform::unix::{EventLoopBuilderExtUnix, WindowExtUnix};
use tao::window::{Window, WindowId};
use wry::{WebContext, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

/// What every window's page shares: wry's context (where the pages keep their data), WebKit's own context behind it
/// (wry keeps it to itself: taken from the first window's page, for views), and where WebKit keeps the pages' icons
/// (views report them as `view.icon`; WebKit only keeps them with a database).
pub struct Shared {
    pub context: WebContext,
    webkit: Option<webkit2gtk::WebContext>,
    favicons: PathBuf,
    proxy: EventLoopProxy<UserEvent>,
    dev: bool,
}

impl Shared {
    pub fn new(store: PathBuf, proxy: EventLoopProxy<UserEvent>, dev: bool) -> Shared {
        Shared { context: WebContext::new(Some(store.clone())), webkit: None, favicons: store.join("favicons"), proxy, dev }
    }
}

/// Before the event loop is built. Docks and window lists match windows to the installed menu entry (StartupWMClass
/// = the id) by WM_CLASS on X11 and the app id on Wayland, both taken from the program name, which is the file's name
/// unless set. A profile is its own entry (`<id>.<profile>`): a web site wrapped as an app gets its own icon in the
/// dock.
pub fn prepare(builder: &mut EventLoopBuilder<UserEvent>, m: &Manifest, dev: bool, profile: Option<&str>, class: &str) {
    gtk::glib::set_prgname(Some(class));
    // A GTK application id is also a D-Bus name: a second process with the same one only forwards "activate" to the
    // first and exits. That is single-instance by GTK, and only right for the installed copy of a single-instance app
    // (which phpxe-desktop already hands over through its control socket). A dev run (`phpxe-desktop run`) must
    // start beside the installed copy that may be running (xe-developer running its own clone), and a
    // multi-instance app must open again. A profile run is single-instance by its own control socket alone.
    if !dev && m.single_instance && profile.is_none() {
        builder.with_app_id(m.id.clone());
    }
    // An app that places its own windows (desktop widgets) prefers X11 (XWayland on a Wayland desktop): Wayland lets no
    // window choose where it goes or stay below the others. GDK_BACKEND, the computer's setting, still wins.
    if let Some(b) = &m.window.backend {
        gtk::gdk::set_allowed_backends(&format!("{b},*"));
    }
}

/// Once the event loop exists (gdk needs GTK started, which building the event loop does; no window exists yet).
pub fn started(class: &str) {
    gtk::gdk::set_program_class(class);
}

/// What a window's page needs from the window it's in.
pub struct PageParams {
    pub window: WindowId,
    pub label: String,
    /// Shows another site: left alone when it leaves the app's address.
    pub browser: bool,
    /// The bar's height: the page takes that much at the top and views fill the rest.
    pub bar: Option<f64>,
    pub skip_taskbar: bool,
    pub shortcuts: Shortcuts,
    pub proxy: EventLoopProxy<UserEvent>,
    pub origin: String,
    /// "<origin>/?__phpxe=<token>": how a window that lost the token cookie loads its address again.
    pub token_root: String,
    pub third_party_cookies: bool,
}

/// A window's page: wry's view (everything the rest of the app does with a page goes through it).
pub struct Page(WebView);

impl Deref for Page {
    type Target = WebView;
    fn deref(&self) -> &WebView {
        &self.0
    }
}

impl Page {
    /// Every half second (`App::tick`): nothing to do here, WebKit's own timers watch the page (`watch_page`).
    pub fn tick(&self) {}

    /// The window changed size: GTK lays the page out itself.
    pub fn resized(&self, _size: tao::dpi::PhysicalSize<u32>, _scale: f64) {}
}

/// Builds a window's page into `window` (`configure` adds what every page gets: the address, the bridge, handlers)
/// and wires what WebKit does for it: the hung-page watch, the icon database, the bar and its views when asked, the
/// load watch (`UserEvent::Ready`, staying on the app), the token rejoin, third-party cookies, and the shortcuts
/// (heard by the GTK window before any widget: a shortcut never reaches a view's page).
pub fn build_page(shared: &mut Shared, window: &Window, p: PageParams, configure: impl for<'b> FnOnce(WebViewBuilder<'b>) -> WebViewBuilder<'b>) -> Result<(Page, Option<Views>)> {
    if p.skip_taskbar {
        gtk::prelude::GtkWindowExt::set_skip_pager_hint(window.gtk_window(), true);
    }
    {
        // The window hears every key first, whichever widget has the focus (GTK's own handler, which hands the key
        // to the focused widget, runs after this one), so a shortcut never reaches a view's page.
        use gtk::prelude::WidgetExt;
        let proxy = p.proxy.clone();
        let shortcuts = p.shortcuts.clone();
        let id = p.window;
        window.gtk_window().connect_key_press_event(move |_, e| {
            use gtk::gdk::keys::constants as k;
            let shortcuts = shortcuts.borrow();
            if shortcuts.is_empty() {
                return gtk::glib::Propagation::Proceed;
            }
            let state = e.state() & gtk::accelerator_get_default_mod_mask();
            // Shift+Tab arrives as ISO_Left_Tab; a letter with Shift as its capital.
            let kv = if e.keyval() == k::ISO_Left_Tab { k::Tab } else { e.keyval().to_lower() };
            match shortcuts.iter().find(|s| *kv == s.key && state == s.mods) {
                Some(s) => {
                    let _ = proxy.send_event(UserEvent::Shortcut { window: id, key: s.name.clone() });
                    gtk::glib::Propagation::Stop
                }
                None => gtk::glib::Propagation::Proceed,
            }
        });
    }
    let vbox = window.default_vbox().ok_or_else(|| anyhow!("the window has no room for a page"))?;
    let builder = configure(WebViewBuilder::new_with_web_context(&mut shared.context));
    let webview = builder.build_gtk(vbox).context("the page")?;
    {
        use webkit2gtk::{WebContextExt, WebViewExt};
        watch_page(&webview.webview());
        if shared.webkit.is_none() {
            let ctx = webview.webview().context();
            if let Some(c) = &ctx {
                c.set_favicon_database_directory(Some(&shared.favicons.to_string_lossy()));
            }
            shared.webkit = ctx;
        }
    }
    let views = p.bar.map(|h| give_bar(vbox, &webview.webview(), &p.label, h));
    {
        use webkit2gtk::{LoadEvent, WebViewExt};
        let proxy = p.proxy.clone();
        let origin = p.origin.clone();
        let (id, browser) = (p.window, p.browser);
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
                let _ = proxy.send_event(UserEvent::Ready { window: id });
            }
        });
    }
    if !p.browser {
        rejoin_on_lost_token(&webview, p.token_root, p.origin);
    }
    if p.third_party_cookies {
        allow_third_party_cookies(&webview);
    }
    Ok((Page(webview), views))
}

/// Window managers place a new window on the screen and cut it to the room there is themselves: nothing to do.
pub fn fit_to_screen(_window: &Window) {}

/// Keeps a window below or above the others. Asked for while the window is being shown, the layer can reach the
/// window manager before it manages the window and be lost (openbox): it's asked again once it has had time to.
pub fn keep_layer(window: &Window, layer: &str) {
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

/// WebKitGTK accepts cookies only from the page's own site by default: a player from another site, framed in the app,
/// then loses the cookie its video address is tied to. Manifest `window.thirdPartyCookies` turns that off.
fn allow_third_party_cookies(webview: &WebView) {
    use webkit2gtk::{CookieAcceptPolicy, CookieManagerExt, WebViewExt, WebsiteDataManagerExt};
    if let Some(cookies) = webview.webview().website_data_manager().and_then(|m| m.cookie_manager()) {
        cookies.set_accept_policy(CookieAcceptPolicy::Always);
    }
}

/// A window that asks its app without the token cookie (a reload or a restarted page process before the cookie was
/// kept, as on a slow first start after boot) gets the router's 403, marked `X-Phpxe-Token: missing`. The window
/// then loads the same address again through the token, at most once every few seconds (never a loop).
fn rejoin_on_lost_token(webview: &WebView, first_root: String, origin: String) {
    use std::cell::Cell;
    use gtk::glib::prelude::Cast;
    use webkit2gtk::{PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt, URIResponseExt, WebViewExt};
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
        let Some(url) = super::rejoin_url(&uri, &origin, &token) else { return false };
        d.ignore();
        v.load_uri(&url);
        true
    });
}

/// A page that hangs or whose process ends is restarted: a `run_javascript("0")` check every `CHECK_EVERY`,
/// unanswered for `HUNG_FOR` (or WebKit's own is-web-process-responsive false that long) = `terminate_web_process`;
/// web-process-terminated = `reload`, but the third end within a minute (`Crashes`) = `crash_page`, never a loop.
fn watch_page(view: &webkit2gtk::WebView) {
    use std::cell::Cell;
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

// region Shortcuts

/// A key combination a window's page asked to hear about, as GTK matches it.
pub struct Shortcut {
    pub name: String,
    key: u32,
    mods: gtk::gdk::ModifierType,
}

/// A window's shortcuts, shared with its key-press handler so `window.setShortcuts` can replace them.
pub type Shortcuts = Rc<RefCell<Vec<Shortcut>>>;

/// Key combinations a page wants told about (`window.shortcut`) whichever part of the window has the keyboard, a view
/// (another site's page) included: ["ctrl+t", "ctrl+shift+tab", "alt+left", "f5"].
pub fn parse_shortcuts(list: Option<&Value>) -> Result<Vec<Shortcut>> {
    let mut shortcuts = Vec::new();
    for sc in list.and_then(Value::as_array).into_iter().flatten() {
        let name = sc.as_str().ok_or_else(|| anyhow!("a shortcut is a string like \"ctrl+t\""))?;
        let (key, mods) = accelerator(name).map(|a| gtk::accelerator_parse(&a)).unwrap_or((0, gtk::gdk::ModifierType::empty()));
        if key == 0 {
            bail!("\"{name}\" isn't a shortcut (like \"ctrl+t\", \"ctrl+shift+tab\", \"alt+left\" or \"f5\")");
        }
        shortcuts.push(Shortcut { name: name.to_string(), key, mods });
    }
    Ok(shortcuts)
}

/// "ctrl+shift+tab" → "<Control><Shift>Tab", what GTK parses; None for anything that isn't one key with modifiers.
fn accelerator(shortcut: &str) -> Option<String> {
    let (m, key) = split_shortcut(shortcut)?;
    let mut mods = String::new();
    if m.ctrl {
        mods.push_str("<Control>");
    }
    if m.shift {
        mods.push_str("<Shift>");
    }
    if m.alt {
        mods.push_str("<Alt>");
    }
    if m.meta {
        mods.push_str("<Super>");
    }
    Some(format!("{mods}{}", key_name(&key)?))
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

// region Views

/// A window's views (tabs): a `gtk::Stack` under the bar, named after the window's label (how `tell` finds the
/// window again), each view a plain `webkit2gtk::WebView` in it named "view-N".
#[derive(Clone)]
pub struct Views(gtk::Stack);

/// Views are numbered across the app ("view-1", "view-2", …); the number is the view's widget name.
static NEXT_VIEW: AtomicU32 = AtomicU32::new(1);

/// Makes a window's page its bar (`h` pixels at the top of `vbox`) and adds the stack its views go in.
fn give_bar(vbox: &gtk::Box, page: &webkit2gtk::WebView, label: &str, h: f64) -> Views {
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
    Views(stack)
}

/// A window opened without a bar (an app's first window) becomes one: its page shrinks to the bar and a stack for
/// views takes the rest.
pub fn add_bar(page: &Page, _window: &Window, label: &str, h: f64) -> Result<Views> {
    let webview = page.webview();
    let vbox = gtk::prelude::WidgetExt::parent(&webview).and_then(|p| gtk::prelude::Cast::downcast::<gtk::Box>(p).ok()).ok_or_else(|| anyhow!("the window's page isn't in a box"))?;
    Ok(give_bar(&vbox, &webview, label, h))
}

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

impl Views {
    /// The view named `id` in this window, if it's here.
    fn find(&self, id: &str) -> Option<webkit2gtk::WebView> {
        use gtk::glib::prelude::Cast;
        use gtk::prelude::{ContainerExt, WidgetExt};
        self.0.children().into_iter().find(|c| c.widget_name() == id).and_then(|c| c.downcast::<webkit2gtk::WebView>().ok())
    }

    fn get(&self, id: &str) -> Result<webkit2gtk::WebView> {
        self.find(id).ok_or_else(|| anyhow!("there's no view \"{id}\""))
    }

    pub fn has(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    pub fn count(&self) -> usize {
        gtk::prelude::ContainerExt::children(&self.0).len()
    }

    /// A new view on `url`, shown unless `show` is false (a background tab). Returns its name.
    pub fn open(&self, shared: &mut Shared, _window: &Window, url: &str, show: bool) -> Result<String> {
        use gtk::prelude::{StackExt, WidgetExt};
        use webkit2gtk::WebViewExt;
        let context = shared.webkit.as_ref().ok_or_else(|| anyhow!("no window has loaded yet"))?;
        let view = new_view(&shared.proxy, shared.dev, &self.0, Some(context), None);
        view.load_uri(url);
        if show {
            self.0.set_visible_child(&view);
            view.grab_focus();
        }
        Ok(view.widget_name().to_string())
    }

    pub fn show(&self, id: &str) -> Result<()> {
        use gtk::prelude::{StackExt, WidgetExt};
        let v = self.get(id)?;
        self.0.set_visible_child(&v);
        v.grab_focus();
        Ok(())
    }

    pub fn close(&self, id: &str) -> Result<()> {
        drop_view(&self.get(id)?);
        Ok(())
    }

    pub fn load(&self, id: &str, url: &str) -> Result<()> {
        webkit2gtk::WebViewExt::load_uri(&self.get(id)?, url);
        Ok(())
    }

    pub fn back(&self, id: &str) -> Result<()> {
        webkit2gtk::WebViewExt::go_back(&self.get(id)?);
        Ok(())
    }

    pub fn forward(&self, id: &str) -> Result<()> {
        webkit2gtk::WebViewExt::go_forward(&self.get(id)?);
        Ok(())
    }

    pub fn reload(&self, id: &str) -> Result<()> {
        webkit2gtk::WebViewExt::reload(&self.get(id)?);
        Ok(())
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        webkit2gtk::WebViewExt::stop_loading(&self.get(id)?);
        Ok(())
    }

    /// The page's zoom (1 = as it is), kept while the view lives.
    pub fn zoom(&self, id: &str, zoom: f64) -> Result<()> {
        webkit2gtk::WebViewExt::set_zoom_level(&self.get(id)?, zoom);
        Ok(())
    }

    /// The view goes to another window's views (`to`), as a tab there, shown when `show`.
    pub fn move_to(&self, id: &str, to: &Views, show: bool) -> Result<()> {
        use gtk::prelude::{ContainerExt, StackExt, WidgetExt};
        let v = self.get(id)?;
        if to.0 != self.0 {
            let name = v.widget_name().to_string();
            self.0.remove(&v);
            to.0.add_named(&v, &name);
            v.show();
        }
        if show {
            to.0.set_visible_child(&v);
        }
        Ok(())
    }

    /// Every view here, as `view.list` shows them (`window` = this window's label).
    pub fn list(&self, window: &str) -> Vec<Value> {
        use gtk::glib::prelude::Cast;
        use gtk::prelude::ContainerExt;
        self.0.children().into_iter().filter_map(|c| c.downcast::<webkit2gtk::WebView>().ok()).map(|v| view_json(&v, &self.0, window)).collect()
    }

    pub fn devtools(&self, id: &str) -> Result<()> {
        use webkit2gtk::{WebInspectorExt, WebViewExt};
        if let Some(i) = self.get(id)?.inspector() {
            i.show();
        }
        Ok(())
    }

    /// The bar's height; 0 hides it (a page gone full screen on its own terms).
    pub fn set_bar(&self, h: f64) -> Result<()> {
        use gtk::prelude::WidgetExt;
        let bar = bar_of(&self.0).ok_or_else(|| anyhow!("the window has no bar"))?;
        if h < 1.0 {
            bar.set_visible(false);
        } else {
            bar.set_size_request(-1, h.round() as i32);
            bar.set_visible(true);
        }
        Ok(())
    }

    /// The window changed size: GTK lays the views out itself.
    pub fn resized(&self, _size: tao::dpi::PhysicalSize<u32>, _scale: f64) {}

    /// Every half second: WebKit's own timers watch the views (`watch_page`).
    pub fn tick(&self) {}
}

// endregion

// region Dialogs

/// A message box on the UI thread (the one tao runs GTK on), modal to `parent`; true = OK or Yes. Never rfd's here: it
/// hands the box to a GTK thread of its own and blocks this one until it's answered, but only this thread can run what
/// it queued, so the window froze for good.
pub fn message_box(parent: Option<&Window>, title: &str, message: &str, kind: MsgKind, buttons: Buttons) -> bool {
    use gtk::prelude::*;
    let kind = match kind {
        MsgKind::Info => gtk::MessageType::Info,
        MsgKind::Warning => gtk::MessageType::Warning,
        MsgKind::Error => gtk::MessageType::Error,
    };
    let buttons = match buttons {
        Buttons::Ok => gtk::ButtonsType::Ok,
        Buttons::OkCancel => gtk::ButtonsType::OkCancel,
        Buttons::YesNo => gtk::ButtonsType::YesNo,
    };
    let parent = parent.map(|w| w.gtk_window().clone());
    let d = gtk::MessageDialog::new(parent.as_ref(), gtk::DialogFlags::MODAL, kind, buttons, title);
    d.set_title(title);
    d.set_secondary_text(Some(message));
    let answer = d.run();
    // SAFETY: made here, and nothing else holds it.
    unsafe { d.destroy() };
    matches!(answer, gtk::ResponseType::Ok | gtk::ResponseType::Yes)
}

/// A file chooser on the UI thread, modal to the window that asked. FileChooserNative uses the desktop's own picker
/// through the portal where there is one. Cancelled = no paths.
pub fn file_dialog(parent: Option<&Window>, args: &Value, kind: FileKind, multiple: bool) -> Vec<PathBuf> {
    use gtk::prelude::*;
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    let parent = parent.map(|w| w.gtk_window().clone());
    let action = match kind {
        FileKind::Open => gtk::FileChooserAction::Open,
        FileKind::Folder => gtk::FileChooserAction::SelectFolder,
        FileKind::Save => gtk::FileChooserAction::Save,
    };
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
    let filters = super::filters(args);
    for (name, ext) in &filters {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&format!("{name} ({})", ext.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(", "))));
        for e in ext {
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

// endregion

#[cfg(test)]
mod tests {
    use super::*;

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
