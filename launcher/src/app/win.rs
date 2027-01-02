//! The windows on Windows: WebView2 (Microsoft Edge's engine, part of Windows), through wry and the webview2-com
//! crate for what wry doesn't wrap (the page's processes, favicons, the document's responses, key presses). The same
//! interface as `app/gtk.rs`, which `app/mod.rs` uses as `ui`.
//!
//! Every page and view is a child of its tao window with bounds of its own (`Layout`: the bar page at the top, the
//! views below), set again when the window changes size (`resized`). Pop-ups keep their opener: wry's
//! `NewWindowResponse::Create` takes a view made in the opener's environment.

use super::{Buttons, CHECK_EVERY, Crashes, FileKind, HUNG_FOR, LOG_FILE, MsgKind, ShortcutMods, UserEvent, ViewAsk, crash_page, open_outside, split_shortcut, stays_in_app};
use crate::manifest::Manifest;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tao::dpi::{PhysicalPosition, PhysicalSize};
use tao::event_loop::{EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowId};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContainsFullScreenElementChangedEventHandler, ContentLoadingEventHandler, DocumentTitleChangedEventHandler, FaviconChangedEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler, WebResourceResponseReceivedEventHandler, WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR};
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

/// What every window's page shares: wry's context (the user data folder: where the pages keep their data).
pub struct Shared {
    pub context: WebContext,
    dev: bool,
}

impl Shared {
    pub fn new(store: PathBuf, _proxy: EventLoopProxy<UserEvent>, dev: bool) -> Shared {
        Shared { context: WebContext::new(Some(store)), dev }
    }
}

/// Before the event loop is built: the taskbar groups the windows and matches them to the Start Menu entry by the
/// application user model id. A profile is its own entry (`<id>.<profile>`). Single instance is the control
/// channel's doing on every system (`launch::app_main`), nothing to ask of Windows.
pub fn prepare(_builder: &mut EventLoopBuilder<UserEvent>, _m: &Manifest, _dev: bool, _profile: Option<&str>, class: &str) {
    crate::platform::app_user_model_id(class);
}

/// Once the event loop exists: nothing more to tell Windows.
pub fn started(_class: &str) {}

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

/// Where a window's page and views go: the whole window, or the bar at the top and the views below it.
struct Layout {
    size: PhysicalSize<u32>,
    scale: f64,
    /// The bar's height (logical pixels); None = the page is the whole window, there are no views.
    bar: Option<f64>,
    /// `window.setBar` 0: the bar is hidden and the views take everything.
    bar_hidden: bool,
    /// A view's page went full screen: the same, until it leaves.
    fullscreen: bool,
}

impl Layout {
    fn bar_px(&self) -> u32 {
        match self.bar {
            Some(h) if !self.bar_hidden && !self.fullscreen => ((h * self.scale).round() as u32).min(self.size.height),
            Some(_) => 0,
            None => self.size.height,
        }
    }

    fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { position: PhysicalPosition::new(x as i32, y as i32).into(), size: PhysicalSize::new(w, h).into() }
    }

    /// The window's own page: everything, or the bar.
    fn page_rect(&self) -> Rect {
        Self::rect(0, 0, self.size.width, self.bar_px())
    }

    /// A view: what's left under the bar.
    fn view_rect(&self) -> Rect {
        let bar = self.bar_px();
        Self::rect(0, bar, self.size.width, self.size.height.saturating_sub(bar))
    }
}

/// What every page and view of a window knows about it.
#[derive(Clone)]
struct Ctx {
    window: WindowId,
    label: String,
    hwnd: isize,
    layout: Rc<RefCell<Layout>>,
    shortcuts: Shortcuts,
    proxy: EventLoopProxy<UserEvent>,
    dev: bool,
}

/// A window's page: wry's view (everything the rest of the app does with a page goes through it).
pub struct Page {
    view: Rc<WebView>,
    ctx: Ctx,
    watch: Rc<Watch>,
}

impl Deref for Page {
    type Target = WebView;
    fn deref(&self) -> &WebView {
        &self.view
    }
}

impl Page {
    /// Every half second (`App::tick`): the hung-page check.
    pub fn tick(&self) {
        self.watch.tick(&self.view);
    }

    /// The window changed size: the page follows (and the views through `Views::resized`, which shares the layout).
    pub fn resized(&self, size: PhysicalSize<u32>, scale: f64) {
        let rect = {
            let mut l = self.ctx.layout.borrow_mut();
            l.size = size;
            l.scale = scale;
            l.page_rect()
        };
        let _ = self.view.set_bounds(rect);
    }
}

/// A raw window handle for a window known only by its HWND (a view made from inside another view's handler).
struct Hwnd(isize);

impl HasWindowHandle for Hwnd {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let raw = Win32WindowHandle::new(NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?);
        // SAFETY: the window lives as long as its `Views` (and the handle is only used to make a child at once).
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) })
    }
}

/// A Windows string for one COM call: keep the Vec alive while the PCWSTR is used.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads a string a WebView2 getter writes into a PWSTR.
fn pwstr(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut p = PWSTR::null();
    match get(&mut p) {
        Ok(()) => take_pwstr(p),
        Err(_) => String::new(),
    }
}

fn boolean(get: impl FnOnce(*mut BOOL) -> windows::core::Result<()>) -> bool {
    let mut b = BOOL(0);
    get(&mut b).is_ok() && b.as_bool()
}

/// Builds a window's page into `window` (`configure` adds what every page gets: the address, the bridge, handlers)
/// and wires what WebView2 does for it: `UserEvent::Ready` when the document starts arriving, staying on the app,
/// the token rejoin, the hung-page watch, the shortcuts (heard by the control before the page: a shortcut never
/// reaches a view's page), full screen, and the bar with its views when asked.
pub fn build_page(shared: &mut Shared, window: &Window, p: PageParams, configure: impl for<'b> FnOnce(WebViewBuilder<'b>) -> WebViewBuilder<'b>) -> Result<(Page, Option<Views>)> {
    if p.skip_taskbar {
        let _ = window.set_skip_taskbar(true);
    }
    let layout = Rc::new(RefCell::new(Layout { size: window.inner_size(), scale: window.scale_factor(), bar: p.bar, bar_hidden: false, fullscreen: false }));
    let rect = layout.borrow().page_rect();
    let ctx = Ctx { window: p.window, label: p.label.clone(), hwnd: window.hwnd(), layout, shortcuts: p.shortcuts.clone(), proxy: p.proxy.clone(), dev: shared.dev };
    let builder = configure(WebViewBuilder::new_with_web_context(&mut shared.context)).with_bounds(rect);
    let view = Rc::new(builder.build_as_child(window).context("the page")?);
    let core = view.webview();
    let controller = view.controller();
    // SAFETY: COM calls on the page's own objects, on the UI thread; each handler only touches what it captured.
    unsafe {
        // The document's first bytes arrived (WebKit's Committed): time to show the window.
        let (proxy, id) = (p.proxy.clone(), p.window);
        let mut token = 0i64;
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, _| {
                let _ = proxy.send_event(UserEvent::Ready { window: id });
                Ok(())
            })),
            &mut token,
        )?;
        if !p.browser {
            // The app's windows stay on the app. A link or script going to another site opens in the person's
            // browser; a server redirect off the app (an open redirect, say a path a widget or --page asked for)
            // is only stopped. Browser windows were opened on another site on purpose and are left alone.
            // The address being navigated to is kept for the rejoin below (a frame's 403 isn't the window's).
            let navigating: Rc<RefCell<String>> = Rc::default();
            let (origin, nav) = (p.origin.clone(), navigating.clone());
            core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(a) = args else { return Ok(()) };
                    let uri = pwstr(|u| a.Uri(u));
                    if !stays_in_app(&uri, &origin) {
                        a.SetCancel(true)?;
                        if !boolean(|b| a.IsRedirected(b)) {
                            open_outside(&uri);
                        }
                        return Ok(());
                    }
                    *nav.borrow_mut() = uri;
                    Ok(())
                })),
                &mut token,
            )?;
            rejoin_on_lost_token(&core, navigating, p.token_root, p.origin.clone());
        }
        hear_shortcuts(&controller, &ctx)?;
        hear_fullscreen(&core, &ctx, String::new())?;
    }
    let watch = Rc::new(Watch::default());
    watch_process(&core, &watch, None);
    // WebView2 (Chromium) takes cookies from any site framed in a page unless the person set Edge to block them:
    // `thirdPartyCookies` has nothing to turn on here.
    let _ = p.third_party_cookies;
    let page = Page { view: view.clone(), ctx: ctx.clone(), watch };
    let views = p.bar.map(|_| Views::new(ctx, view));
    Ok((page, views))
}

/// A window opened without a bar (an app's first window) becomes one: its page shrinks to the bar and the views
/// take the rest.
pub fn add_bar(page: &Page, _window: &Window, _label: &str, h: f64) -> Result<Views> {
    let rect = {
        let mut l = page.ctx.layout.borrow_mut();
        l.bar = Some(h);
        l.bar_hidden = false;
        l.page_rect()
    };
    page.view.set_bounds(rect)?;
    Ok(Views::new(page.ctx.clone(), page.view.clone()))
}

/// Windows makes a window the size it's asked for, taskbar or not: one larger than its screen's work area (the
/// screen without the taskbar; a laptop at 150% has some 700 pixels of height) had its lower edge under the taskbar.
/// Cut to that area and moved inside it, before it's shown.
pub fn fit_to_screen(window: &Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the handle is this live window's, and `info` is a MONITORINFO with its size set.
    let known = unsafe { GetMonitorInfoW(MonitorFromWindow(HWND(window.hwnd() as _), MONITOR_DEFAULTTONEAREST), &mut info).as_bool() };
    let Ok(at) = window.outer_position() else { return };
    if !known {
        return;
    }
    let (outer, inner) = (window.outer_size(), window.inner_size());
    let area = (info.rcWork.left, info.rcWork.top, info.rcWork.right, info.rcWork.bottom);
    let Some((x, y, w, h)) = super::fit_rect((at.x, at.y, outer.width as i32, outer.height as i32), area) else { return };
    // (In logs/launcher.log: what a window that still looks wrong was measured as.)
    eprintln!(
        "window fit: {}x{} at {},{} cut to {w}x{h} at {x},{y} (work area {},{} to {},{}, scale {})",
        outer.width, outer.height, at.x, at.y, area.0, area.1, area.2, area.3, window.scale_factor()
    );
    // The frame (title bar, borders) stays what it is: the page's part takes the cut.
    let frame = (outer.width.saturating_sub(inner.width), outer.height.saturating_sub(inner.height));
    window.set_inner_size(PhysicalSize::new((w as u32).saturating_sub(frame.0).max(1), (h as u32).saturating_sub(frame.1).max(1)));
    window.set_outer_position(PhysicalPosition::new(x, y));
}

/// Windows keeps a window below or above the others by itself once tao asked at creation: nothing to do again.
pub fn keep_layer(_window: &Window, _layer: &str) {}

/// A window that asks its app without the token cookie (a reload or a restarted page process before the cookie was
/// kept, as on a slow first start after boot) gets the router's 403, marked `X-Phpxe-Token: missing`. The window
/// then loads the same address again through the token, at most once every few seconds (never a loop).
unsafe fn rejoin_on_lost_token(core: &ICoreWebView2, navigating: Rc<RefCell<String>>, first_root: String, origin: String) {
    let Ok(core2) = core.cast::<ICoreWebView2_2>() else { return };
    let token = first_root.split("__phpxe=").nth(1).unwrap_or("").to_string();
    let last: Rc<std::cell::Cell<Option<Instant>>> = Rc::default();
    let mut t = 0i64;
    // SAFETY: as the caller's.
    let _ = unsafe {
        core2.add_WebResourceResponseReceived(
            &WebResourceResponseReceivedEventHandler::create(Box::new(move |sender, args| {
                let (Some(v), Some(a)) = (sender, args) else { return Ok(()) };
                let uri = a.Request().map(|r| pwstr(|u| r.Uri(u))).unwrap_or_default();
                // Only the window's own page (a frame's or a script's 403 isn't the window's address).
                if token.is_empty() || uri != *navigating.borrow() || !uri.starts_with(&origin) || uri.contains("__phpxe=") {
                    return Ok(());
                }
                let Ok(response) = a.Response() else { return Ok(()) };
                let mut status = 0i32;
                let _ = response.StatusCode(&mut status);
                let missing = response.Headers().is_ok_and(|h| pwstr(|p| h.GetHeader(PCWSTR::from_raw(wide("X-Phpxe-Token").as_ptr()), p)) == "missing");
                if status != 403 || !missing || last.get().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5)) {
                    return Ok(());
                }
                last.set(Some(Instant::now()));
                if let Some(url) = super::rejoin_url(&uri, &origin, &token) {
                    let w = wide(&url);
                    let _ = v.Navigate(PCWSTR::from_raw(w.as_ptr()));
                }
                Ok(())
            })),
            &mut t,
        )
    };
}

/// A page's key presses reach the control before the page: the window's shortcuts are matched there, so a shortcut
/// never reaches a view's page. The modifiers are read from the keyboard's state at the time.
unsafe fn hear_shortcuts(controller: &ICoreWebView2Controller, ctx: &Ctx) -> Result<()> {
    let (shortcuts, proxy, window) = (ctx.shortcuts.clone(), ctx.proxy.clone(), ctx.window);
    let mut token = 0i64;
    // SAFETY: as the caller's.
    unsafe {
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(a) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND(0);
                a.KeyEventKind(&mut kind)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                    return Ok(());
                }
                let list = shortcuts.borrow();
                if list.is_empty() {
                    return Ok(());
                }
                let mut vk = 0u32;
                a.VirtualKey(&mut vk)?;
                let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                let mods = ShortcutMods { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU), meta: down(VK_LWIN) || down(VK_RWIN) };
                if let Some(s) = list.iter().find(|s| s.key == vk && s.mods == mods) {
                    a.SetHandled(true)?;
                    let _ = proxy.send_event(UserEvent::Shortcut { window, key: s.name.clone() });
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// An element of the page went full screen (a video): WebView2 only fills its own bounds, so the window is asked to go
/// full screen with it (`ViewAsk::Fullscreen`; `view` = "" for the window's own page), and back.
unsafe fn hear_fullscreen(core: &ICoreWebView2, ctx: &Ctx, view: String) -> Result<()> {
    let (proxy, label) = (ctx.proxy.clone(), ctx.label.clone());
    let mut token = 0i64;
    // SAFETY: as the caller's.
    unsafe {
        core.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
                let Some(v) = sender else { return Ok(()) };
                let on = boolean(|b| v.ContainsFullScreenElement(b));
                let _ = proxy.send_event(UserEvent::ViewAsk { label: label.clone(), view: view.clone(), what: ViewAsk::Fullscreen(on) });
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

// region Watching a page

/// A page that hangs or whose process ends is restarted: a script check (`"0"`) every `CHECK_EVERY`, unanswered for
/// `HUNG_FOR` = `reload` (WebView2 has no call to end a page's process; Chromium restarts an unresponsive one on its
/// own terms, `ProcessFailed` RENDER_PROCESS_UNRESPONSIVE); a page process that exited = `reload`, but the third end
/// within a minute (`Crashes`) = `crash_page`, never a loop.
#[derive(Default)]
struct Watch {
    /// When the check now waiting was sent (None = none waiting). Shared with the answer, which arrives on another
    /// thread as far as wry is concerned.
    asked: Arc<Mutex<Option<Instant>>>,
    last: std::cell::Cell<Option<Instant>>,
}

impl Watch {
    fn tick(&self, view: &WebView) {
        if self.last.get().is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return;
        }
        self.last.set(Some(Instant::now()));
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        match *asked {
            Some(at) if at.elapsed() >= HUNG_FOR => {
                *asked = None;
                eprintln!("the page didn't answer for {} seconds: loading it again", HUNG_FOR.as_secs());
                let _ = view.reload();
            }
            Some(_) => {}
            None => {
                *asked = Some(Instant::now());
                let a = self.asked.clone();
                if view.evaluate_script_with_callback("0", move |_| *a.lock().unwrap_or_else(|e| e.into_inner()) = None).is_err() {
                    *asked = None;
                }
            }
        }
    }
}

/// `ProcessFailed`: the page's process ended (or Chromium gave up on it) → reload, or the crash page after too many.
fn watch_process(core: &ICoreWebView2, watch: &Rc<Watch>, view: Option<String>) {
    let crashes: Rc<RefCell<Crashes>> = Rc::default();
    let asked = watch.asked.clone();
    let mut token = 0i64;
    // SAFETY: a COM call on the page's own object; the handler only touches what it captured.
    let _ = unsafe {
        core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |sender, args| {
                let (Some(v), Some(a)) = (sender, args) else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
                a.ProcessFailedKind(&mut kind)?;
                let what = match kind {
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "ended",
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => "stopped responding",
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                        eprintln!("WebView2's browser process ended: the windows can't be drawn any more");
                        return Ok(());
                    }
                    // A GPU or utility process WebView2 starts again itself.
                    _ => return Ok(()),
                };
                *asked.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let url = pwstr(|u| v.Source(u));
                let name = view.as_deref().map(|id| format!("view {id}")).unwrap_or_else(|| "the page".to_string());
                if crashes.borrow_mut().too_many(Instant::now()) {
                    eprintln!("{name}'s process {what} at {url}: the third time in a minute, so it's left stopped");
                    let html = wide(&crash_page(&url, what, LOG_FILE.get().map(|p| p.as_path())));
                    let _ = v.NavigateToString(PCWSTR::from_raw(html.as_ptr()));
                    return Ok(());
                }
                eprintln!("{name}'s process {what} at {url}: loading it again");
                let _ = v.Reload();
                Ok(())
            })),
            &mut token,
        )
    };
}

// endregion

// region Shortcuts

/// A key combination a window's page asked to hear about, as Windows reports it: a virtual-key code + modifiers.
pub struct Shortcut {
    pub name: String,
    key: u32,
    mods: ShortcutMods,
}

/// A window's shortcuts, shared with its key handlers so `window.setShortcuts` can replace them.
pub type Shortcuts = Rc<RefCell<Vec<Shortcut>>>;

/// Key combinations a page wants told about (`window.shortcut`) whichever part of the window has the keyboard, a view
/// (another site's page) included: ["ctrl+t", "ctrl+shift+tab", "alt+left", "f5"].
pub fn parse_shortcuts(list: Option<&Value>) -> Result<Vec<Shortcut>> {
    let mut shortcuts = Vec::new();
    for sc in list.and_then(Value::as_array).into_iter().flatten() {
        let name = sc.as_str().ok_or_else(|| anyhow!("a shortcut is a string like \"ctrl+t\""))?;
        let Some((mods, key)) = split_shortcut(name).and_then(|(m, k)| Some((m, vk_for(&k)?))) else {
            bail!("\"{name}\" isn't a shortcut (like \"ctrl+t\", \"ctrl+shift+tab\", \"alt+left\" or \"f5\")");
        };
        shortcuts.push(Shortcut { name: name.to_string(), key, mods });
    }
    Ok(shortcuts)
}

/// A key as a shortcut names it → its Windows virtual-key code.
fn vk_for(k: &str) -> Option<u32> {
    let code = match k {
        "tab" => 0x09,
        "left" => 0x25,
        "right" => 0x27,
        "up" => 0x26,
        "down" => 0x28,
        "escape" | "esc" => 0x1B,
        "enter" | "return" => 0x0D,
        "space" => 0x20,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "plus" | "equal" | "equals" => 0xBB,
        "minus" => 0xBD,
        "comma" => 0xBC,
        "period" => 0xBE,
        "slash" => 0xBF,
        "backslash" => 0xDC,
        "grave" | "backquote" => 0xC0,
        "bracketleft" => 0xDB,
        "bracketright" => 0xDD,
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => k.to_ascii_uppercase().as_bytes()[0] as u32,
        k if k.len() >= 2 && k.starts_with('f') => {
            let n: u32 = k[1..].parse().ok().filter(|n| (1..=24).contains(n))?;
            0x6F + n
        }
        _ => return None,
    };
    Some(code)
}

// endregion

// region Views

/// A window's views (tabs): WebView2 children of the window under the bar, one shown at a time.
#[derive(Clone)]
pub struct Views(Rc<RefCell<Inner>>);

struct Inner {
    ctx: Ctx,
    /// The bar page, laid out again when the bar changes.
    page: Rc<WebView>,
    entries: Vec<Entry>,
    shown: Option<String>,
}

#[derive(Clone)]
struct Entry {
    id: String,
    view: Rc<WebView>,
    state: Rc<RefCell<State>>,
    watch: Rc<Watch>,
    /// The views this one is in now (`view.move` changes it): where its events go.
    place: Rc<RefCell<Views>>,
}

/// What a view's page reports, kept for `view.list`.
#[derive(Default)]
struct State {
    title: String,
    url: String,
    loading: bool,
    progress: f64,
    back: bool,
    forward: bool,
}

/// Views are numbered across the app ("view-1", "view-2", …).
static NEXT_VIEW: AtomicU32 = AtomicU32::new(1);

/// Tells the bar page of the view's window (`view.*` events).
fn tell(place: &Rc<RefCell<Views>>, name: &'static str, data: Value) {
    let views = place.borrow().clone();
    let (proxy, label) = {
        let inner = views.0.borrow();
        (inner.ctx.proxy.clone(), inner.ctx.label.clone())
    };
    let _ = proxy.send_event(UserEvent::View { label, name, data });
}

impl Views {
    fn new(ctx: Ctx, page: Rc<WebView>) -> Views {
        Views(Rc::new(RefCell::new(Inner { ctx, page, entries: Vec::new(), shown: None })))
    }

    fn entry(&self, id: &str) -> Result<Entry> {
        self.0.borrow().entries.iter().find(|e| e.id == id).cloned().ok_or_else(|| anyhow!("there's no view \"{id}\""))
    }

    pub fn has(&self, id: &str) -> bool {
        self.0.borrow().entries.iter().any(|e| e.id == id)
    }

    pub fn count(&self) -> usize {
        self.0.borrow().entries.len()
    }

    /// A new view in this window, hidden, made from `builder` (the shared context for `view.open`; the opener's
    /// environment for a pop-up). Its page gets no bridge: it's another site. Nothing of `self` is borrowed while
    /// it's built: building runs the message loop, and the other views' handlers may run meanwhile.
    fn make(&self, builder: WebViewBuilder<'_>, url: Option<&str>) -> Result<Entry> {
        let id = format!("view-{}", NEXT_VIEW.fetch_add(1, Ordering::Relaxed));
        let (ctx, rect) = {
            let inner = self.0.borrow();
            (inner.ctx.clone(), inner.ctx.layout.borrow().view_rect())
        };
        let place: Rc<RefCell<Views>> = Rc::new(RefCell::new(self.clone()));
        let mut b = builder.with_devtools(ctx.dev).with_clipboard(true).with_bounds(rect).with_visible(false);
        if let Some(u) = url {
            b = b.with_url(u);
        }
        // A pop-up (window.open, target=_blank, a middle click) is a view of its own, made in the opener's
        // environment so the new page keeps its `opener` (a sign-in pop-up answers the page that opened it); the
        // bar page is told (`view.newWindow`) and shows, moves or closes it. wry runs this outside WebView2's own
        // callback, so the view can be made here and now.
        let (p, i) = (place.clone(), id.clone());
        b = b.with_new_window_req_handler(move |url, features| {
            let kind = if features.size.is_some() || features.position.is_some() { "popup" } else { "link" };
            let views = p.borrow().clone();
            match views.make(WebViewBuilder::new().with_environment(features.opener.environment.clone()), None) {
                Ok(new) => {
                    tell(&p, "view.newWindow", json!({"view": i, "url": url, "new": new.id, "kind": kind}));
                    NewWindowResponse::Create { webview: new.view.webview() }
                }
                Err(e) => {
                    eprintln!("can't open a view for {url}: {e:#}");
                    NewWindowResponse::Deny
                }
            }
        });
        let view = Rc::new(b.build_as_child(&Hwnd(ctx.hwnd)).context("the view")?);
        let watch = Rc::new(Watch::default());
        let entry = Entry { id: id.clone(), view: view.clone(), state: Rc::default(), watch: watch.clone(), place: place.clone() };
        wire_view(&entry, &ctx)?;
        watch_process(&view.webview(), &watch, Some(id));
        self.0.borrow_mut().entries.push(entry.clone());
        Ok(entry)
    }

    /// A new view on `url`, shown unless `show` is false (a background tab). Returns its name.
    pub fn open(&self, shared: &mut Shared, _window: &Window, url: &str, show: bool) -> Result<String> {
        let entry = self.make(WebViewBuilder::new_with_web_context(&mut shared.context), Some(url))?;
        if show {
            self.show(&entry.id)?;
        }
        Ok(entry.id)
    }

    pub fn show(&self, id: &str) -> Result<()> {
        let e = self.entry(id)?;
        let before = self.0.borrow_mut().shown.replace(id.to_string());
        if let Some(b) = before.filter(|b| b != id).and_then(|b| self.entry(&b).ok()) {
            let _ = b.view.set_visible(false);
        }
        let rect = self.0.borrow().ctx.layout.borrow().view_rect();
        let _ = e.view.set_bounds(rect);
        e.view.set_visible(true)?;
        let _ = e.view.focus();
        Ok(())
    }

    /// Takes a view out of its window and destroys it; the view shown before it (the last one) takes its place.
    pub fn close(&self, id: &str) -> Result<()> {
        let e = self.entry(id)?;
        let next = {
            let mut inner = self.0.borrow_mut();
            inner.entries.retain(|x| x.id != id);
            if inner.shown.as_deref() == Some(id) {
                inner.shown = None;
                inner.entries.last().map(|x| x.id.clone())
            } else {
                None
            }
        };
        drop(e);
        if let Some(n) = next {
            self.show(&n)?;
        }
        Ok(())
    }

    pub fn load(&self, id: &str, url: &str) -> Result<()> {
        self.entry(id)?.view.load_url(url)?;
        Ok(())
    }

    pub fn back(&self, id: &str) -> Result<()> {
        // SAFETY: a COM call on the view's own object, on the UI thread.
        unsafe { self.entry(id)?.view.webview().GoBack()? };
        Ok(())
    }

    pub fn forward(&self, id: &str) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.entry(id)?.view.webview().GoForward()? };
        Ok(())
    }

    pub fn reload(&self, id: &str) -> Result<()> {
        self.entry(id)?.view.reload()?;
        Ok(())
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.entry(id)?.view.webview().Stop()? };
        Ok(())
    }

    /// The page's zoom (1 = as it is), kept while the view lives.
    pub fn zoom(&self, id: &str, zoom: f64) -> Result<()> {
        self.entry(id)?.view.zoom(zoom)?;
        Ok(())
    }

    /// The view goes to another window's views (`to`), as a tab there, shown when `show`.
    pub fn move_to(&self, id: &str, to: &Views, show: bool) -> Result<()> {
        let e = self.entry(id)?;
        if !Rc::ptr_eq(&self.0, &to.0) {
            let hwnd = to.0.borrow().ctx.hwnd;
            e.view.reparent(hwnd)?;
            {
                let mut from = self.0.borrow_mut();
                from.entries.retain(|x| x.id != id);
                if from.shown.as_deref() == Some(id) {
                    from.shown = None;
                }
            }
            *e.place.borrow_mut() = to.clone();
            let _ = e.view.set_visible(false);
            to.0.borrow_mut().entries.push(e);
        }
        if show {
            to.show(id)?;
        }
        Ok(())
    }

    /// Every view here, as `view.list` shows them (`window` = this window's label).
    pub fn list(&self, window: &str) -> Vec<Value> {
        let inner = self.0.borrow();
        inner
            .entries
            .iter()
            .map(|e| {
                let s = e.state.borrow();
                json!({
                    "view": e.id, "window": window, "url": s.url, "title": s.title, "loading": s.loading, "progress": s.progress,
                    "canGoBack": s.back, "canGoForward": s.forward, "shown": inner.shown.as_deref() == Some(e.id.as_str()),
                })
            })
            .collect()
    }

    pub fn devtools(&self, id: &str) -> Result<()> {
        self.entry(id)?.view.open_devtools();
        Ok(())
    }

    /// The bar's height; 0 hides it (the views take the whole window).
    pub fn set_bar(&self, h: f64) -> Result<()> {
        {
            let inner = self.0.borrow();
            let mut l = inner.ctx.layout.borrow_mut();
            if h < 1.0 {
                l.bar_hidden = true;
            } else {
                l.bar = Some(h);
                l.bar_hidden = false;
            }
        }
        self.relayout();
        Ok(())
    }

    /// A view's page went full screen (or left it): the bar goes away with it and comes back.
    pub fn fullscreen(&self, on: bool) {
        self.0.borrow().ctx.layout.borrow_mut().fullscreen = on;
        self.relayout();
    }

    /// The window changed size: the views follow (the page through `Page::resized`, which shares the layout).
    pub fn resized(&self, size: PhysicalSize<u32>, scale: f64) {
        {
            let inner = self.0.borrow();
            let mut l = inner.ctx.layout.borrow_mut();
            l.size = size;
            l.scale = scale;
        }
        self.relayout();
    }

    /// The bar page and every view take their places in the layout.
    fn relayout(&self) {
        let (page, views, page_rect, view_rect) = {
            let inner = self.0.borrow();
            let l = inner.ctx.layout.borrow();
            (inner.page.clone(), inner.entries.iter().map(|e| e.view.clone()).collect::<Vec<_>>(), l.page_rect(), l.view_rect())
        };
        let _ = page.set_bounds(page_rect);
        for v in views {
            let _ = v.set_bounds(view_rect);
        }
    }

    /// Every half second: the views' hung-page checks.
    pub fn tick(&self) {
        let entries: Vec<Entry> = self.0.borrow().entries.clone();
        for e in entries {
            e.watch.tick(&e.view);
        }
    }
}

/// What the bar page hears from a view: its title, address, loading and icon (a tab strip), full screen (the bar
/// goes with it) and the page closing itself.
fn wire_view(e: &Entry, ctx: &Ctx) -> Result<()> {
    let core = e.view.webview();
    let controller = e.view.controller();
    let mut token = 0i64;
    // SAFETY: COM calls on the view's own object, on the UI thread.
    let address = |v: &ICoreWebView2, s: &mut State| unsafe {
        s.url = pwstr(|u| v.Source(u));
        s.back = boolean(|b| v.CanGoBack(b));
        s.forward = boolean(|b| v.CanGoForward(b));
    };
    // SAFETY: COM calls on the view's own objects, on the UI thread; each handler only touches what it captured.
    unsafe {
        {
            let (p, i, st) = (e.place.clone(), e.id.clone(), e.state.clone());
            core.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(v) = sender else { return Ok(()) };
                    let title = pwstr(|t| v.DocumentTitle(t));
                    st.borrow_mut().title = title.clone();
                    tell(&p, "view.title", json!({"view": i, "title": title}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let (p, i, st) = (e.place.clone(), e.id.clone(), e.state.clone());
            core.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(v) = sender else { return Ok(()) };
                    let mut s = st.borrow_mut();
                    address(&v, &mut s);
                    tell(&p, "view.url", json!({"view": i, "url": s.url, "canGoBack": s.back, "canGoForward": s.forward}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let (p, i, st) = (e.place.clone(), e.id.clone(), e.state.clone());
            core.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(v) = sender else { return Ok(()) };
                    let mut s = st.borrow_mut();
                    address(&v, &mut s);
                    tell(&p, "view.url", json!({"view": i, "url": s.url, "canGoBack": s.back, "canGoForward": s.forward}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let (p, i, st) = (e.place.clone(), e.id.clone(), e.state.clone());
            core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, _| {
                    {
                        let mut s = st.borrow_mut();
                        s.loading = true;
                        s.progress = 0.0;
                    }
                    tell(&p, "view.loading", json!({"view": i, "loading": true, "progress": 0.0}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let (p, i, st) = (e.place.clone(), e.id.clone(), e.state.clone());
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                    {
                        let mut s = st.borrow_mut();
                        s.loading = false;
                        s.progress = 1.0;
                    }
                    tell(&p, "view.loading", json!({"view": i, "loading": false, "progress": 1.0}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        if let Ok(core15) = core.cast::<ICoreWebView2_15>() {
            let (p, i) = (e.place.clone(), e.id.clone());
            core15.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(v) = sender else { return Ok(()) };
                    let icon = v.cast::<ICoreWebView2_15>().ok().map(|v| pwstr(|u| v.FaviconUri(u))).filter(|u| !u.is_empty());
                    tell(&p, "view.icon", json!({"view": i, "icon": icon}));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let (proxy, label, i) = (ctx.proxy.clone(), ctx.label.clone(), e.id.clone());
            core.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    let _ = proxy.send_event(UserEvent::ViewAsk { label: label.clone(), view: i.clone(), what: ViewAsk::Close });
                    Ok(())
                })),
                &mut token,
            )?;
        }
        hear_fullscreen(&core, ctx, e.id.clone())?;
        hear_shortcuts(&controller, ctx)?;
    }
    Ok(())
}

// endregion

// region Dialogs

/// A message box, modal to `parent`; true = OK or Yes. rfd's own on Windows (a task dialog): it runs on this thread
/// and needs no loop of its own.
pub fn message_box(parent: Option<&Window>, title: &str, message: &str, kind: MsgKind, buttons: Buttons) -> bool {
    let level = match kind {
        MsgKind::Info => rfd::MessageLevel::Info,
        MsgKind::Warning => rfd::MessageLevel::Warning,
        MsgKind::Error => rfd::MessageLevel::Error,
    };
    let buttons = match buttons {
        Buttons::Ok => rfd::MessageButtons::Ok,
        Buttons::OkCancel => rfd::MessageButtons::OkCancel,
        Buttons::YesNo => rfd::MessageButtons::YesNo,
    };
    let mut d = rfd::MessageDialog::new().set_title(title).set_description(message).set_level(level).set_buttons(buttons);
    if let Some(w) = parent {
        d = d.set_parent(w);
    }
    matches!(d.show(), rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes)
}

/// A file chooser (the system's own), modal to the window that asked. Cancelled = no paths.
pub fn file_dialog(parent: Option<&Window>, args: &Value, kind: FileKind, multiple: bool) -> Vec<PathBuf> {
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    let title = match kind {
        FileKind::Save => "Save",
        FileKind::Folder => {
            if multiple {
                "Choose folders"
            } else {
                "Choose a folder"
            }
        }
        FileKind::Open => {
            if multiple {
                "Open files"
            } else {
                "Open a file"
            }
        }
    };
    let mut d = rfd::FileDialog::new().set_title(s("title").unwrap_or(title));
    if let Some(w) = parent {
        d = d.set_parent(w);
    }
    if let Some(p) = s("path") {
        let p = Path::new(p);
        if p.is_dir() {
            d = d.set_directory(p);
        } else if let Some(dir) = p.parent().filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
            if p.is_file() && !matches!(kind, FileKind::Save) {
                if let Some(name) = p.file_name() {
                    d = d.set_file_name(name.to_string_lossy());
                }
            }
        }
    }
    if matches!(kind, FileKind::Save) {
        if let Some(name) = s("name") {
            d = d.set_file_name(name);
        }
    }
    let filters = super::filters(args);
    for (name, ext) in &filters {
        d = d.add_filter(name, ext);
    }
    if !filters.is_empty() && !matches!(kind, FileKind::Folder) {
        d = d.add_filter("All files", &["*"]);
    }
    match (kind, multiple) {
        (FileKind::Save, _) => d.save_file().into_iter().collect(),
        (FileKind::Folder, true) => d.pick_folders().unwrap_or_default(),
        (FileKind::Folder, false) => d.pick_folder().into_iter().collect(),
        (FileKind::Open, true) => d.pick_files().unwrap_or_default(),
        (FileKind::Open, false) => d.pick_file().into_iter().collect(),
    }
}

// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_become_virtual_keys() {
        assert_eq!(vk_for("t"), Some(0x54));
        assert_eq!(vk_for("1"), Some(0x31));
        assert_eq!(vk_for("tab"), Some(0x09));
        assert_eq!(vk_for("f5"), Some(0x74));
        assert_eq!(vk_for("f24"), Some(0x87));
        assert_eq!(vk_for("f25"), None);
        assert_eq!(vk_for("ab"), None);
        assert!(parse_shortcuts(Some(&json!(["ctrl+t", "Ctrl+Shift+Tab", "alt+left", "f5"]))).is_ok());
        assert!(parse_shortcuts(Some(&json!(["ctrl"]))).is_err());
        assert!(parse_shortcuts(Some(&json!(["ctrl+t+u"]))).is_err());
    }

    #[test]
    fn the_layout_splits_bar_and_views() {
        let mut l = Layout { size: PhysicalSize::new(800, 600), scale: 2.0, bar: Some(40.0), bar_hidden: false, fullscreen: false };
        assert_eq!(l.bar_px(), 80);
        l.bar_hidden = true;
        assert_eq!(l.bar_px(), 0);
        l.bar_hidden = false;
        l.fullscreen = true;
        assert_eq!(l.bar_px(), 0);
        l.fullscreen = false;
        l.bar = None;
        assert_eq!(l.bar_px(), 600, "no bar: the page is the whole window");
    }
}
