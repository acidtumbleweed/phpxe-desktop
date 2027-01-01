//! The tray icon (Linux): a StatusNotifierItem with a com.canonical.dbusmenu menu (Open, Quit), spoken over D-Bus with
//! gio, which GTK already brings: no tray library in every app's launcher. It runs on the UI thread (GTK's main
//! context, which tao's loop drives); clicks come back as `UserEvent::Tray`. Shown where the desktop has a tray host
//! (org.kde.StatusNotifierWatcher: KDE, Xfce, Cinnamon, MATE, Budgie, GNOME with its AppIndicator extension).

use crate::app::UserEvent;
use gtk::gio;
use gtk::glib::prelude::*;
use gtk::glib::{self, Variant};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use tao::event_loop::EventLoopProxy;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";

const ITEM_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/>
<property name="WindowId" type="i" access="read"/><property name="IconName" type="s" access="read"/>
<property name="IconPixmap" type="a(iiay)" access="read"/><property name="AttentionIconName" type="s" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/><property name="ItemIsMenu" type="b" access="read"/>
<property name="Menu" type="o" access="read"/>
<method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
<signal name="NewTitle"/><signal name="NewIcon"/><signal name="NewToolTip"/>
<signal name="NewStatus"><arg name="status" type="s"/></signal>
</interface></node>"#;

const MENU_XML: &str = r#"<node><interface name="com.canonical.dbusmenu">
<property name="Version" type="u" access="read"/><property name="TextDirection" type="s" access="read"/>
<property name="Status" type="s" access="read"/><property name="IconThemePath" type="as" access="read"/>
<method name="GetLayout"><arg type="i" name="parentId" direction="in"/><arg type="i" name="recursionDepth" direction="in"/>
<arg type="as" name="propertyNames" direction="in"/><arg type="u" name="revision" direction="out"/>
<arg type="(ia{sv}av)" name="layout" direction="out"/></method>
<method name="GetGroupProperties"><arg type="ai" name="ids" direction="in"/><arg type="as" name="propertyNames" direction="in"/>
<arg type="a(ia{sv})" name="properties" direction="out"/></method>
<method name="GetProperty"><arg type="i" name="id" direction="in"/><arg type="s" name="name" direction="in"/>
<arg type="v" name="value" direction="out"/></method>
<method name="Event"><arg type="i" name="id" direction="in"/><arg type="s" name="eventId" direction="in"/>
<arg type="v" name="data" direction="in"/><arg type="u" name="timestamp" direction="in"/></method>
<method name="EventGroup"><arg type="a(isvu)" name="events" direction="in"/><arg type="ai" name="idErrors" direction="out"/></method>
<method name="AboutToShow"><arg type="i" name="id" direction="in"/><arg type="b" name="needUpdate" direction="out"/></method>
<method name="AboutToShowGroup"><arg type="ai" name="ids" direction="in"/><arg type="ai" name="updatesNeeded" direction="out"/>
<arg type="ai" name="idErrors" direction="out"/></method>
<signal name="ItemsPropertiesUpdated"><arg type="a(ia{sv})" name="updatedProps"/><arg type="a(ia{sv})" name="removedProps"/></signal>
<signal name="LayoutUpdated"><arg type="u" name="revision"/><arg type="i" name="parent"/></signal>
<signal name="ItemActivationRequested"><arg type="i" name="id"/><arg type="u" name="timestamp"/></signal>
</interface></node>"#;

struct State {
    id: String,
    title: String,
    tooltip: String,
    status: String,
    /// [(width, height, ARGB32 big-endian)]
    pixmaps: Vec<(i32, i32, Vec<u8>)>,
    /// (id, label, kind: "" | "separator", command sent back)
    items: Vec<(i32, String, &'static str, &'static str)>,
}

pub struct Tray {
    conn: gio::DBusConnection,
    state: Rc<RefCell<State>>,
    registrations: Vec<gio::RegistrationId>,
    owner: Option<gio::OwnerId>,
    watcher: Option<gio::WatcherId>,
    shown: Rc<std::cell::Cell<bool>>,
    /// A panel has shown the icon at some point in this run (so one being away now is a watcher that left).
    seen: Rc<std::cell::Cell<bool>>,
}

fn has_owner(bus: &gio::DBusConnection, name: &str) -> bool {
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        Some(glib::VariantTy::new("(b)").unwrap()),
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|v| v.child_value(0).get::<bool>())
    .unwrap_or(false)
}

impl Tray {
    /// The icon with its menu, or None when there's no tray host (or no session bus).
    pub fn new(id: &str, name: &str, icon: Option<&(Vec<u8>, u32, u32)>, proxy: EventLoopProxy<UserEvent>) -> Option<Tray> {
        if std::env::var_os("PHPXE_NO_TRAY").is_some() {
            return None;
        }
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        // No tray host yet is fine: at login the panel often starts after the apps. The icon registers whenever one
        // appears (and again if it restarts); `shown()` says whether one has it now.
        let shown = Rc::new(std::cell::Cell::new(has_owner(&conn, WATCHER)));
        let seen = Rc::new(std::cell::Cell::new(shown.get()));
        let pixmaps = icon.map(|(rgba, w, h)| [64u32, 32, 22].iter().map(|&s| argb(rgba, *w, *h, s)).collect()).unwrap_or_default();
        let state = Rc::new(RefCell::new(State {
            id: id.to_string(),
            title: name.to_string(),
            tooltip: name.to_string(),
            status: "Active".into(),
            pixmaps,
            items: vec![(1, format!("Open {name}"), "", "open"), (2, String::new(), "separator", ""), (3, format!("Quit {name}"), "", "quit")],
        }));

        let item_info = gio::DBusNodeInfo::for_xml(ITEM_XML).ok()?.lookup_interface("org.kde.StatusNotifierItem")?;
        let menu_info = gio::DBusNodeInfo::for_xml(MENU_XML).ok()?.lookup_interface("com.canonical.dbusmenu")?;
        let mut registrations = Vec::new();

        let (s1, p1) = (state.clone(), proxy.clone());
        registrations.push(
            conn.register_object(ITEM_PATH, &item_info)
                .method_call(move |_, _, _, _, method, _, inv| {
                    if method == "Activate" {
                        let _ = p1.send_event(UserEvent::Tray("open".into()));
                    }
                    inv.return_value(None);
                })
                .property(move |_, _, _, _, prop| item_property(&s1.borrow(), prop))
                .build()
                .ok()?,
        );
        let (s2, p2) = (state.clone(), proxy);
        registrations.push(
            conn.register_object(MENU_PATH, &menu_info)
                .method_call(move |_, _, _, _, method, params, inv| {
                    let st = s2.borrow();
                    let reply: Option<Variant> = match method {
                        "GetLayout" => Some(Variant::tuple_from_iter([1u32.to_variant(), layout(&st)])),
                        "GetGroupProperties" => {
                            let ids: Vec<i32> = params.child_value(0).get().unwrap_or_default();
                            let rows: Vec<Variant> = st
                                .items
                                .iter()
                                .filter(|i| ids.is_empty() || ids.contains(&i.0))
                                .map(|i| (i.0, props(i)).to_variant())
                                .collect();
                            Some(Variant::tuple_from_iter([Variant::array_from_iter_with_type(glib::VariantTy::new("(ia{sv})").unwrap(), rows)]))
                        }
                        "GetProperty" => {
                            let id: i32 = params.child_value(0).get().unwrap_or(0);
                            let name: String = params.child_value(1).get().unwrap_or_default();
                            let v = st.items.iter().find(|i| i.0 == id).and_then(|i| props(i).remove(&name)).unwrap_or_else(|| "".to_variant());
                            Some(Variant::tuple_from_iter([Variant::from_variant(&v)]))
                        }
                        "Event" => {
                            let id: i32 = params.child_value(0).get().unwrap_or(0);
                            let event: String = params.child_value(1).get().unwrap_or_default();
                            if event == "clicked" {
                                if let Some(i) = st.items.iter().find(|i| i.0 == id && !i.3.is_empty()) {
                                    let _ = p2.send_event(UserEvent::Tray(i.3.into()));
                                }
                            }
                            None
                        }
                        "EventGroup" => {
                            let n = params.child_value(0).n_children();
                            for k in 0..n {
                                let e = params.child_value(0).child_value(k);
                                let id: i32 = e.child_value(0).get().unwrap_or(0);
                                let event: String = e.child_value(1).get().unwrap_or_default();
                                if event == "clicked" {
                                    if let Some(i) = st.items.iter().find(|i| i.0 == id && !i.3.is_empty()) {
                                        let _ = p2.send_event(UserEvent::Tray(i.3.into()));
                                    }
                                }
                            }
                            Some((Vec::<i32>::new(),).to_variant())
                        }
                        "AboutToShow" => Some((false,).to_variant()),
                        "AboutToShowGroup" => Some((Vec::<i32>::new(), Vec::<i32>::new()).to_variant()),
                        _ => None,
                    };
                    inv.return_value(reply.as_ref());
                })
                .property(|_, _, _, _, prop| match prop {
                    "Version" => 3u32.to_variant(),
                    "TextDirection" => "ltr".to_variant(),
                    "Status" => "normal".to_variant(),
                    _ => Vec::<String>::new().to_variant(),
                })
                .build()
                .ok()?,
        );

        // A name of its own, then tell the watcher; again whenever the watcher (re)appears (a shell restart).
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let owner = gio::bus_own_name_on_connection(&conn, &name, gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| {});
        let reg = name.clone();
        let (on, off, was) = (shown.clone(), shown.clone(), seen.clone());
        let watcher = gio::bus_watch_name_on_connection(
            &conn,
            WATCHER,
            gio::BusNameWatcherFlags::NONE,
            move |c, _, _| {
                on.set(true);
                was.set(true);
                register(&c, &reg)
            },
            move |_, _| off.set(false),
        );
        Some(Tray { conn, state, registrations, owner: Some(owner), watcher: Some(watcher), shown, seen })
    }

    /// Whether a tray host (the panel) is there to show the icon right now.
    pub fn shown(&self) -> bool {
        self.shown.get()
    }

    /// Whether a panel has shown the icon at any point in this run: when none does now, the watcher went away
    /// (GNOME's lock screen unloads the AppIndicator extension, a shell or panel restart) and comes back.
    pub fn seen(&self) -> bool {
        self.seen.get()
    }

    pub fn set_tooltip(&self, text: &str) {
        self.state.borrow_mut().tooltip = text.to_string();
        self.signal("NewToolTip", None);
    }

    pub fn set_attention(&self, on: bool) {
        let status = if on { "NeedsAttention" } else { "Active" };
        self.state.borrow_mut().status = status.into();
        self.signal("NewStatus", Some((status,).to_variant()));
    }

    fn signal(&self, name: &str, args: Option<Variant>) {
        let _ = self.conn.emit_signal(None, ITEM_PATH, "org.kde.StatusNotifierItem", name, args.as_ref());
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(w) = self.watcher.take() {
            gio::bus_unwatch_name(w);
        }
        for r in self.registrations.drain(..) {
            let _ = self.conn.unregister_object(r);
        }
        if let Some(o) = self.owner.take() {
            gio::bus_unown_name(o);
        }
        let _ = self.conn.flush_sync(gio::Cancellable::NONE);
    }
}

fn register(conn: &gio::DBusConnection, name: &str) {
    conn.call(
        Some(WATCHER),
        "/StatusNotifierWatcher",
        WATCHER,
        "RegisterStatusNotifierItem",
        Some(&(name,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
        |r| {
            if let Err(e) = r {
                eprintln!("the tray didn't take the icon: {e}");
            }
        },
    );
}

fn item_property(st: &State, prop: &str) -> Variant {
    let pixmaps = || Variant::array_from_iter_with_type(glib::VariantTy::new("(iiay)").unwrap(), st.pixmaps.iter().map(|(w, h, d)| (*w, *h, d.clone()).to_variant()));
    match prop {
        "Category" => "ApplicationStatus".to_variant(),
        "Id" => st.id.to_variant(),
        "Title" => st.title.to_variant(),
        "Status" => st.status.to_variant(),
        "WindowId" => 0i32.to_variant(),
        "IconName" | "AttentionIconName" => "".to_variant(),
        "IconPixmap" => pixmaps(),
        "ToolTip" => ("".to_string(), pixmaps(), st.title.clone(), st.tooltip.clone()).to_variant(),
        "ItemIsMenu" => false.to_variant(),
        "Menu" => glib::variant::ObjectPath::try_from(MENU_PATH.to_string()).unwrap().to_variant(),
        _ => "".to_variant(),
    }
}

fn props(i: &(i32, String, &'static str, &'static str)) -> HashMap<String, Variant> {
    let mut p = HashMap::new();
    if i.2 == "separator" {
        p.insert("type".into(), "separator".to_variant());
    } else {
        p.insert("label".into(), i.1.to_variant());
        p.insert("enabled".into(), true.to_variant());
    }
    p.insert("visible".into(), true.to_variant());
    p
}

/// The menu: root 0 with the items as its children.
fn layout(st: &State) -> Variant {
    let mut root = HashMap::new();
    root.insert("children-display".to_string(), "submenu".to_variant());
    let children: Vec<Variant> = st.items.iter().map(|i| (i.0, props(i), Vec::<Variant>::new()).to_variant()).collect();
    (0i32, root, children).to_variant()
}

/// An RGBA picture as a square `size` pixmap in ARGB32 big-endian (box-averaged, centred).
fn argb(rgba: &[u8], w: u32, h: u32, size: u32) -> (i32, i32, Vec<u8>) {
    let scale = (w.max(h) as f64 / size as f64).max(1e-9);
    let (nw, nh) = (((w as f64 / scale).round() as u32).clamp(1, size), ((h as f64 / scale).round() as u32).clamp(1, size));
    let (ox, oy) = ((size - nw) / 2, (size - nh) / 2);
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..nh {
        for x in 0..nw {
            let x0 = (x as f64 * scale) as u32;
            let x1 = (((x + 1) as f64 * scale) as u32).min(w).max(x0 + 1);
            let y0 = (y as f64 * scale) as u32;
            let y1 = (((y + 1) as f64 * scale) as u32).min(h).max(y0 + 1);
            let mut acc = [0u64; 4];
            let mut n = 0u64;
            for yy in y0..y1.min(h) {
                for xx in x0..x1.min(w) {
                    let i = ((yy * w + xx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u64;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            let o = (((y + oy) * size + x + ox) * 4) as usize;
            out[o] = (acc[3] / n) as u8;
            out[o + 1] = (acc[0] / n) as u8;
            out[o + 2] = (acc[1] / n) as u8;
            out[o + 3] = (acc[2] / n) as u8;
        }
    }
    (size as i32, size as i32, out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn argb_is_square_and_reordered() {
        // 2×1 red-opaque, blue-transparent → 2×2 square, centred on one row.
        let rgba = [255, 0, 0, 255, 0, 0, 255, 0];
        let (w, h, d) = super::argb(&rgba, 2, 1, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&d[0..4], &[255, 255, 0, 0]);
        assert_eq!(&d[4..8], &[0, 0, 0, 255]);
    }
}
