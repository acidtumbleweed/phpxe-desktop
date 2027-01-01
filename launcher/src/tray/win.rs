//! The tray icon on Windows (the notification area), through the tray-icon crate: an icon with a tooltip and a menu
//! (Open, Quit). Clicks and menu choices arrive as `UserEvent::Tray("open" | "quit")`. `tray/sni.rs` is the same
//! interface for Linux panels.

use crate::app::UserEvent;
use std::sync::Mutex;
use tao::event_loop::EventLoopProxy;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct Tray {
    icon: TrayIcon,
}

/// Where the icon's and the menu's events go: set once for the process (the crate has one handler of each kind),
/// so a second tray (there's only ever one) would reuse it.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

/// A plain square in the app's colour when the app has no icon: Windows shows nothing for a tray icon without one.
fn fallback_icon() -> Option<Icon> {
    let rgba: Vec<u8> = (0..32 * 32).flat_map(|_| [0x44, 0x66, 0x99, 0xff]).collect();
    Icon::from_rgba(rgba, 32, 32).ok()
}

impl Tray {
    /// The icon with its menu; None with PHPXE_NO_TRAY or when Windows refuses the icon. Made on the UI thread
    /// once the event loop runs (the crate's window needs a message loop).
    pub fn new(_id: &str, name: &str, icon: Option<&(Vec<u8>, u32, u32)>, proxy: EventLoopProxy<UserEvent>) -> Option<Tray> {
        if std::env::var_os("PHPXE_NO_TRAY").is_some() {
            return None;
        }
        let open = MenuItem::with_id("open", "Open", true, None);
        let quit = MenuItem::with_id("quit", "Quit", true, None);
        let menu = Menu::with_items(&[&open, &PredefinedMenuItem::separator(), &quit]).ok()?;
        let image = icon.and_then(|(rgba, w, h)| Icon::from_rgba(rgba.clone(), *w, *h).ok()).or_else(fallback_icon)?;
        let tray = TrayIconBuilder::new().with_tooltip(name).with_icon(image).with_menu(Box::new(menu)).with_menu_on_left_click(false).build().ok()?;
        let mut slot = PROXY.lock().ok()?;
        if slot.is_none() {
            TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
                // A left click opens the app; the right button shows the menu (the crate does that itself).
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = e {
                    send("open");
                }
            }));
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| match e.id.0.as_str() {
                "open" => send("open"),
                "quit" => send("quit"),
                _ => {}
            })));
        }
        *slot = Some(proxy);
        Some(Tray { icon: tray })
    }

    /// Windows shows a tray icon as soon as it's made: there's no panel to wait for.
    pub fn shown(&self) -> bool {
        true
    }

    pub fn seen(&self) -> bool {
        true
    }

    pub fn set_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    /// The notification area has no "needs attention" state: the tooltip says so instead.
    pub fn set_attention(&self, on: bool) {
        if on {
            let _ = self.icon.set_tooltip(Some("Needs attention"));
        }
    }
}

fn send(what: &str) {
    if let Some(p) = PROXY.lock().ok().and_then(|s| s.clone()) {
        let _ = p.send_event(UserEvent::Tray(what.to_string()));
    }
}
