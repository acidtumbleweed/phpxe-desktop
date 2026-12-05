#!/usr/bin/env python3.12
"""A stand-in tray host for the e2e tests: owns org.kde.StatusNotifierWatcher, takes the app's icon, reads it the way
a panel does (Title, IconPixmap, Menu → GetLayout) into <dir>/host.json, and clicks a menu item when a file
<dir>/click-<label word> appears (click-open, click-quit)."""
import json, os, sys
from gi.repository import Gio, GLib

out = sys.argv[1]
XML = """<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
<method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
<property name="RegisteredStatusNotifierItems" type="as" access="read"/>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<property name="ProtocolVersion" type="i" access="read"/>
</interface></node>"""
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
items = []
state = {}

def call(name, path, iface, method, args, ret):
    return bus.call_sync(name, path, iface, method, args, GLib.VariantType(ret) if ret else None, 0, 2000, None)

def prop(name, path, iface, p):
    return call(name, path, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (iface, p)), "(v)").unpack()[0]

def read_item(service):
    item = "org.kde.StatusNotifierItem"
    menu_path = prop(service, "/StatusNotifierItem", item, "Menu")
    pix = prop(service, "/StatusNotifierItem", item, "IconPixmap")
    layout = call(service, menu_path, "com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])), "(u(ia{sv}av))").unpack()
    labels = [c[1].get("label", "-") for c in layout[1][2]]
    state.update({"service": service, "title": prop(service, "/StatusNotifierItem", item, "Title"),
                  "id": prop(service, "/StatusNotifierItem", item, "Id"),
                  "pixmaps": [[w, h, len(d)] for w, h, d in pix], "menu": labels, "ids": [c[0] for c in layout[1][2]],
                  "menu_path": menu_path})
    with open(os.path.join(out, "host.json"), "w") as f:
        json.dump(state, f)

def method(conn, sender, path, iface, name, params, inv):
    if name == "RegisterStatusNotifierItem":
        service = params.unpack()[0]
        items.append(service)
        inv.return_value(None)
        GLib.timeout_add(300, lambda: (read_item(service), False)[1])
        return
    inv.return_value(None)

def get_prop(conn, sender, path, iface, name):
    return {"RegisteredStatusNotifierItems": GLib.Variant("as", items), "IsStatusNotifierHostRegistered": GLib.Variant("b", True),
            "ProtocolVersion": GLib.Variant("i", 0)}[name]

info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
bus.register_object("/StatusNotifierWatcher", info, method, get_prop, None)
Gio.bus_own_name_on_connection(bus, "org.kde.StatusNotifierWatcher", 0, None, None)

def poll():
    for word in ("open", "quit"):
        f = os.path.join(out, "click-" + word)
        if os.path.exists(f) and state:
            os.remove(f)
            for i, label in zip(state["ids"], state["menu"]):
                if label.lower().startswith(word):
                    call(state["service"], state["menu_path"], "com.canonical.dbusmenu", "Event",
                         GLib.Variant("(isvu)", (i, "clicked", GLib.Variant("s", ""), 0)), None)
    return True

GLib.timeout_add(100, poll)
GLib.MainLoop().run()
