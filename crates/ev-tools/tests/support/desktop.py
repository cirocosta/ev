"""Disposable GTK/Qt fixture. File readback is independent of accessibility."""
import json
import os
from pathlib import Path
import sys

root = Path(sys.argv[1])
kind = sys.argv[2]
clicks = 0
row_count = 100


def write_state():
    state = {"pid": os.getpid(), "toolkit": kind, "text": text(), "clicks": clicks,
             "checked": checked(), "scroll": scroll(), "selection": selection(), "rows": row_count}
    pending = root / "state.pending"
    pending.write_text(json.dumps(state, ensure_ascii=False))
    pending.replace(root / "state.json")


def clicked(*_):
    global clicks
    clicks += 1
    status(f"Activated {clicks}")
    write_state()


def grow_rows():
    global row_count
    if not (root / "large-tree").exists():
        return
    (root / "large-tree").unlink()
    for i in range(row_count, 600):
        if kind == "gtk":
            rows.pack_start(Gtk.Label(label=f"Row {i:03}"), False, False, 0)
        else:
            layout.addWidget(QLabel(f"Row {i:03}"))
    if kind == "gtk":
        rows.show_all()
    row_count = 600


if kind == "gtk":
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk, GLib
    window = Gtk.Window(title="ev accessible GTK fixture")
    window.set_default_size(560, 420)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
    window.add(box)
    editor = Gtk.Entry()
    editor.get_accessible().set_name("Editor")
    box.pack_start(editor, False, False, 0)
    button = Gtk.Button(label="Activate")
    button.connect("clicked", clicked)
    box.pack_start(button, False, False, 0)
    check = Gtk.CheckButton(label="Option")
    box.pack_start(check, False, False, 0)
    label = Gtk.Label(label="Ready")
    box.pack_start(label, False, False, 0)
    pane = Gtk.ScrolledWindow()
    pane.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.ALWAYS)
    pane.get_accessible().set_name("Scrollable content")
    rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    rows.get_accessible().set_name("Rows")
    for i in range(100):
        rows.pack_start(Gtk.Label(label=f"Row {i:03}"), False, False, 0)
    pane.add(rows)
    box.pack_start(pane, True, True, 0)
    window.connect("destroy", Gtk.main_quit)
    text = editor.get_text
    checked = check.get_active
    scroll = lambda: pane.get_vadjustment().get_value()
    selection = lambda: list(editor.get_selection_bounds())
    status = label.set_text
    quit_app = Gtk.main_quit
    window.show_all()
    def tick():
        grow_rows()
        if (root / "long-text").exists():
            (root / "long-text").unlink()
            editor.set_text("x" * 5000)
        write_state()
        if (root / "quit").exists():
            quit_app()
            return False
        return True
    GLib.timeout_add(20, tick)
    Gtk.main()
else:
    from PyQt6.QtCore import QTimer
    from PyQt6.QtWidgets import QApplication, QWidget, QVBoxLayout, QLineEdit, QPushButton, QCheckBox, QLabel, QScrollArea
    app = QApplication([])
    window = QWidget()
    window.setWindowTitle("ev accessible Qt fixture")
    window.resize(560, 420)
    box = QVBoxLayout(window)
    editor = QLineEdit()
    editor.setAccessibleName("Editor")
    box.addWidget(editor)
    button = QPushButton("Activate")
    button.clicked.connect(clicked)
    box.addWidget(button)
    check = QCheckBox("Option")
    box.addWidget(check)
    label = QLabel("Ready")
    box.addWidget(label)
    pane = QScrollArea()
    pane.setAccessibleName("Scrollable content")
    rows = QWidget()
    rows.setAccessibleName("Rows")
    layout = QVBoxLayout(rows)
    for i in range(100):
        layout.addWidget(QLabel(f"Row {i:03}"))
    pane.setWidget(rows)
    pane.setWidgetResizable(True)
    box.addWidget(pane)
    text = editor.text
    checked = check.isChecked
    scroll = lambda: pane.verticalScrollBar().value()
    selection = lambda: [editor.selectionStart(), len(editor.selectedText().encode("utf-16-le")) // 2]
    status = label.setText
    quit_app = app.quit
    window.show()
    timer = QTimer()
    def tick():
        grow_rows()
        if (root / "long-text").exists():
            (root / "long-text").unlink()
            editor.setText("x" * 5000)
        if (root / "quit").exists():
            quit_app()
        else:
            write_state()
    timer.timeout.connect(tick)
    timer.start(20)
    app.exec()
