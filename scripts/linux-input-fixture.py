#!/usr/bin/env python3
"""The GTK windows scripts/linux-input.test.mjs types into: `main` has the
fields, `other` stands for the window the person is working in."""
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

kind = sys.argv[1]
window = Gtk.Window(title="LHOther" if kind == "other" else "LHMain")
window.set_default_size(420, 300)
window.move(30 if kind == "other" else 480, 40)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
window.add(box)


def field(widget, name):
    widget.get_accessible().set_name(name)
    box.pack_start(widget, False, False, 0)
    return widget


if kind == "other":
    field(Gtk.Entry(), "Other")
else:
    query = field(Gtk.Entry(), "Query")
    sent = Gtk.Label(label="sent: nothing")
    box.pack_start(sent, False, False, 0)
    held = Gtk.Label(label="query: ")
    box.pack_start(held, False, False, 0)
    query.connect("changed", lambda entry: held.set_text("query: " + entry.get_text()))
    query.connect("activate", lambda entry: sent.set_text("sent: " + entry.get_text()))
    field(Gtk.Entry(visibility=False), "Secret")
    notes = field(Gtk.TextView(), "Notes")
    lines = Gtk.Label(label="notes: ")
    box.pack_start(lines, False, False, 0)
    buffer = notes.get_buffer()
    buffer.connect("changed", lambda b: lines.set_text("notes: " + b.get_property("text").replace("\n", "|")))
window.connect("destroy", Gtk.main_quit)
window.show_all()
Gtk.main()
