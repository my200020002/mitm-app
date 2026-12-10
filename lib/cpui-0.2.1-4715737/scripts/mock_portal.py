"""A stand-in for the XDG desktop portal's Settings and FileChooser interfaces, for
scripts/portal-test.sh.

Settings reports a dark color scheme and subpixel text in BGR order with slight hinting, and
switches to light and grayscale 1.5 seconds after the first read. FileChooser chooses, in the
current folder asked for, a file named after the title, two with "multiple", and fails for the
title "fail"; saving is cancelled.
"""
import urllib.parse

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

INTERFACE = "org.freedesktop.portal.Settings"
APPEARANCE = ("org.freedesktop.appearance", "color-scheme")
GNOME = "org.gnome.desktop.interface"


class NotFound(dbus.DBusException):
    _dbus_error_name = "org.freedesktop.portal.Error.NotFound"


class Settings(dbus.service.Object):
    scheduled = False
    values = {
        APPEARANCE: dbus.UInt32(1),
        (GNOME, "font-antialiasing"): dbus.String("rgba"),
        (GNOME, "font-rgba-order"): dbus.String("bgr"),
        (GNOME, "font-hinting"): dbus.String("slight"),
    }

    @dbus.service.method(INTERFACE, in_signature="ss", out_signature="v")
    def Read(self, namespace, key):
        if not self.scheduled:
            self.scheduled = True
            GLib.timeout_add(1500, self.switch)
        value = self.values.get((namespace, key))
        if value is None:
            raise NotFound(f"{namespace} {key}")
        # The real portal wraps the value in a variant twice.
        return type(value)(value, variant_level=2)

    @dbus.service.signal(INTERFACE, signature="ssv")
    def SettingChanged(self, namespace, key, value):
        pass

    def switch(self):
        self.SettingChanged(*APPEARANCE, dbus.UInt32(2, variant_level=1))
        self.SettingChanged(GNOME, "font-antialiasing", dbus.String("grayscale", variant_level=1))
        return False


class FileChooser(dbus.service.Object):
    @dbus.service.method(
        "org.freedesktop.portal.FileChooser",
        in_signature="ssa{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def OpenFile(self, parent, title, options, sender):
        folder = bytes(options["current_folder"]).rstrip(b"\0")
        names = [title, title + "2"] if options.get("multiple") else [title]
        uris = ["file://" + urllib.parse.quote(folder + b"/" + n.encode()) for n in names]
        if title == "fail":
            return self.answer(sender, options, 2, {})
        return self.answer(sender, options, 0, {"uris": dbus.Array(uris, signature="s")})

    @dbus.service.method(
        "org.freedesktop.portal.FileChooser",
        in_signature="ssa{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def SaveFile(self, parent, title, options, sender):
        return self.answer(sender, options, 1, {})

    def answer(self, sender, options, code, results):
        token = options["handle_token"]
        path = f"/org/freedesktop/portal/desktop/request/{sender[1:].replace('.', '_')}/{token}"
        request = Request(bus, path)
        GLib.timeout_add(100, lambda: request.Response(code, results) and False)
        return dbus.ObjectPath(path)


class Request(dbus.service.Object):
    @dbus.service.signal("org.freedesktop.portal.Request", signature="ua{sv}")
    def Response(self, code, results):
        pass


dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
name = dbus.service.BusName("org.freedesktop.portal.Desktop", bus)


class Portal(Settings, FileChooser):
    """Both interfaces on the one object."""


portal = Portal(bus, "/org/freedesktop/portal/desktop")
GLib.MainLoop().run()
