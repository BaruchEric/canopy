#!/usr/bin/env python3
"""The parts of a Linux desktop the app talks to, for app/scripts/check-linux.py: a notification
service or a tray, on the session bus this process is given.

    linux-desktop.py notices    prints NOTICE {json} for each notice sent to it
    linux-desktop.py tray       prints ITEM <bus name> <path> for each icon that registers

A line on its standard input is an order. `click <id>` clicks a notice, `close <id>` takes it
away, `menu` prints MENU [json labels] of the last icon, and `pick <words>` picks the menu row
that starts with them. It ends when its input does.
"""

from __future__ import annotations

import json
import sys

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

NOTES = "org.freedesktop.Notifications"
WATCHER = "org.kde.StatusNotifierWatcher"
MENU = "com.canonical.dbusmenu"


def say(*words: object) -> None:
    print(*words, flush=True)


class Notices(dbus.service.Object):
    def __init__(self, bus: dbus.Bus):
        super().__init__(dbus.service.BusName(NOTES, bus), "/org/freedesktop/Notifications")
        self.last = 0

    @dbus.service.method(NOTES, in_signature="", out_signature="as")
    def GetCapabilities(self):
        return ["actions", "body", "body-markup"]

    @dbus.service.method(NOTES, in_signature="", out_signature="ssss")
    def GetServerInformation(self):
        return ("check", "canopy", "1", "1.2")

    @dbus.service.method(NOTES, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, replaces, icon, title, body, actions, hints, expire):
        if not replaces:
            self.last += 1
        number = int(replaces) or self.last
        say("NOTICE", json.dumps({"id": number, "replaces": int(replaces), "app": str(app), "title": str(title), "body": str(body), "actions": [str(a) for a in actions]}))
        return dbus.UInt32(number)

    @dbus.service.method(NOTES, in_signature="u", out_signature="")
    def CloseNotification(self, number):
        self.NotificationClosed(number, 3)

    @dbus.service.signal(NOTES, signature="us")
    def ActionInvoked(self, number, action):
        pass

    @dbus.service.signal(NOTES, signature="uu")
    def NotificationClosed(self, number, reason):
        pass

    def order(self, line: str) -> None:
        what, _, number = line.partition(" ")
        if what == "click":
            self.ActionInvoked(dbus.UInt32(int(number)), "default")
            self.NotificationClosed(dbus.UInt32(int(number)), 2)
        elif what == "close":
            self.NotificationClosed(dbus.UInt32(int(number)), 2)


class Tray(dbus.service.Object):
    def __init__(self, bus: dbus.Bus):
        super().__init__(dbus.service.BusName(WATCHER, bus), "/StatusNotifierWatcher")
        self.bus = bus
        self.item: tuple[str, str] | None = None

    @dbus.service.method(WATCHER, in_signature="s", out_signature="", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, service, sender=None):
        self.item = (str(sender), str(service)) if str(service).startswith("/") else (str(service), "/StatusNotifierItem")
        say("ITEM", *self.item)

    @dbus.service.method(WATCHER, in_signature="s", out_signature="")
    def RegisterStatusNotifierHost(self, service):
        pass

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return self.GetAll(interface)[name]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface):
        return {
            "IsStatusNotifierHostRegistered": True,
            "ProtocolVersion": dbus.Int32(0),
            "RegisteredStatusNotifierItems": dbus.Array(["".join(self.item)] if self.item else [], signature="s"),
        }

    def rows(self) -> tuple[dbus.Interface, list[tuple[int, str]]]:
        assert self.item
        name, path = self.item
        props = dbus.Interface(self.bus.get_object(name, path, introspect=False), dbus.PROPERTIES_IFACE)
        menu = dbus.Interface(self.bus.get_object(name, props.Get("org.kde.StatusNotifierItem", "Menu"), introspect=False), MENU)
        _, (_, _, rows) = menu.GetLayout(dbus.Int32(0), dbus.Int32(-1), dbus.Array([], signature="s"))
        return menu, [(int(row[0]), str(row[1].get("label", ""))) for row in rows if row[1].get("label")]

    def order(self, line: str) -> None:
        try:
            menu, rows = self.rows()
        except (AssertionError, dbus.DBusException) as err:
            say("MENU", json.dumps([f"no menu: {err}"]))
            return
        if line == "menu":
            say("MENU", json.dumps([label for _, label in rows]))
        elif line.startswith("pick "):
            for number, label in rows:
                if label.startswith(line[5:]):
                    menu.Event(dbus.Int32(number), "clicked", dbus.String("", variant_level=1), dbus.UInt32(0))


def main() -> None:
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    part = Notices(bus) if sys.argv[1] == "notices" else Tray(bus)
    loop = GLib.MainLoop()

    def read(source, condition) -> bool:
        line = sys.stdin.readline()
        if not line:
            loop.quit()
            return False
        part.order(line.strip())
        return True

    GLib.io_add_watch(sys.stdin.fileno(), GLib.IO_IN | GLib.IO_HUP, read)
    say("READY")
    loop.run()


if __name__ == "__main__":
    main()
