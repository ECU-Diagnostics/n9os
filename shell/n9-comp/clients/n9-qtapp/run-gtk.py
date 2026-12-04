#!/usr/bin/env python3
"""GTK4-приложение для стенда n9-comp. Использование: run-gtk.py <лог> <режим>
режимы: text, menu (Gtk.PopoverMenu), dialog (Gtk.Window modal), fullscreen, combo (Gtk.DropDown).
Пишет события в лог (клавиши, фокус, размер)."""
import sys, gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk, GLib, Gio

LOG, MODE = sys.argv[1], sys.argv[2]
AFTER = int(sys.argv[3]) if len(sys.argv) > 3 else 800

def log(s):
    with open(LOG, "a") as f:
        f.write(s + "\n")

class App(Gtk.Application):
    def __init__(self):
        super().__init__(application_id="org.n9.GtkProbe")

    def do_activate(self):
        win = Gtk.ApplicationWindow(application=self, title="N9Gtk")
        win.maximize()
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.entry = Gtk.TextView()
        self.entry.set_vexpand(True)
        box.append(self.entry)
        self.btn = Gtk.MenuButton(label="menu")
        menu = Gio.Menu()
        menu.append("Копировать", "app.copy")
        menu.append("Вставить", "app.paste")
        self.btn.set_menu_model(menu)
        pop = self.btn.get_popover()
        pop.connect("map", lambda *_: log("popup-shown menu"))
        pop.connect("unmap", lambda *_: log("popup-hidden menu"))
        box.append(self.btn)
        win.set_child(box)
        kc = Gtk.EventControllerKey()
        kc.connect("key-pressed", lambda c, k, code, st: log("key %s" % Gtk.accelerator_name(k, 0)) or False)
        win.add_controller(kc)
        fc = Gtk.EventControllerFocus()
        fc.connect("enter", lambda *_: log("focus-in TextView"))
        fc.connect("leave", lambda *_: log("focus-out TextView"))
        self.entry.add_controller(fc)
        win.connect("notify::default-width", lambda *_: log("resize %dx%d" % (win.get_width(), win.get_height())))
        win.present()
        self.entry.grab_focus()
        self.win = win
        GLib.timeout_add(AFTER, self.later)

    def later(self):
        log("window %dx%d full=%d max=%d" % (self.win.get_width(), self.win.get_height(), self.win.is_fullscreen(), self.win.is_maximized()))
        if MODE == "menu":
            self.btn.popup()
        elif MODE == "dialog":
            d = Gtk.Window(title="Диалог", transient_for=self.win, modal=True)
            d.set_child(Gtk.Label(label="Диалог GTK"))
            d.present()
            GLib.timeout_add(300, lambda: log("dialog %dx%d" % (d.get_width(), d.get_height())) or False)
        elif MODE == "fullscreen":
            self.win.fullscreen()
            GLib.timeout_add(300, lambda: log("window %dx%d full=%d" % (self.win.get_width(), self.win.get_height(), self.win.is_fullscreen())) or False)
        return False

App().run([])
