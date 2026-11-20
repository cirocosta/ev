#!/usr/bin/env python3
"""Passive X Present completion observer for a supplied EV diagnostic XID.

libxcb inserts full_sequence after the first 32 bytes of the XGE packet.
References: xcb.freedesktop.org/manual/present_8h_source.html and
cgit.freedesktop.org/xorg/proto/presentproto/tree/presentproto.txt.
"""
import argparse
import collections
import ctypes as c
import select
import struct
import time
from pathlib import Path

PRESENT_COMPLETE = struct.Struct("=BBHIHBBIIIQIQ")
MARKER = 0x45565452
PIXMAP_MARKER = 0x45565058
GENERIC = 35
COMPLETE_NOTIFY, COMPLETE_MASK = 1, 2
MODES = {0: "copy", 1: "flip", 2: "skip", 3: "suboptimal-copy"}


def library(name, methods):
    lib = c.CDLL(name)
    for symbol, (result, arguments) in methods.items():
        method = getattr(lib, symbol)
        method.restype = result
        method.argtypes = arguments
    return lib


def run(window, seconds, handshake=None):
    p, i, u, q = c.c_void_p, c.c_int, c.c_uint32, c.c_uint64
    class Cookie(c.Structure):
        _fields_ = [("sequence", u)]

    class Extension(c.Structure):
        _fields_ = [("name", c.c_char_p), ("global_id", i)]
    class Screen(c.Structure):
        _fields_ = [
            ("root", u), ("default_colormap", u), ("white_pixel", u), ("black_pixel", u),
            ("current_input_masks", u), ("width_px", c.c_uint16), ("height_px", c.c_uint16),
            ("width_mm", c.c_uint16), ("height_mm", c.c_uint16),
            ("min_maps", c.c_uint16), ("max_maps", c.c_uint16), ("root_visual", u),
            ("backing_stores", c.c_uint8), ("save_unders", c.c_uint8),
            ("root_depth", c.c_uint8), ("allowed_depths_len", c.c_uint8),
        ]

    class Screens(c.Structure):
        _fields_ = [("data", c.POINTER(Screen)), ("rem", i), ("index", i)]

    h, b, short = c.c_uint16, c.c_uint8, c.c_int16
    xcb = library("libxcb.so.1", {
        "xcb_connect": (p, [c.c_char_p, p]),
        "xcb_connection_has_error": (i, [p]),
        "xcb_disconnect": (None, [p]),
        "xcb_generate_id": (u, [p]),
        "xcb_request_check": (p, [p, Cookie]),
        "xcb_get_file_descriptor": (i, [p]),
        "xcb_poll_for_event": (p, [p]),
        "xcb_flush": (i, [p]),
        "xcb_get_extension_data": (p, [p, p]),
        "xcb_get_setup": (p, [p]),
        "xcb_setup_roots_iterator": (Screens, [p]),
        "xcb_screen_next": (None, [c.POINTER(Screens)]),
        "xcb_create_window_checked": (Cookie, [p, b, u, u, short, short, h, h, h, h, u, u, p]),
        "xcb_map_window_checked": (Cookie, [p, u]),
        "xcb_create_pixmap_checked": (Cookie, [p, b, u, u, h, h]),
        "xcb_destroy_window_checked": (Cookie, [p, u]),
    })
    present = library("libxcb-present.so.0", {
        "xcb_present_select_input_checked": (Cookie, [p, u, u, u]),
        "xcb_present_notify_msc_checked": (Cookie, [p, u, u, q, q, q]),
        "xcb_present_pixmap_checked": (Cookie, [p, u, u, u, u, u, short, short, u, u, u, u, q, q, q, u, p]),
    })
    libc = library("libc.so.6", {"free": (None, [p])})
    screen_index = i()
    connection = xcb.xcb_connect(None, c.byref(screen_index))
    if not connection:
        raise SystemExit("xcb_connect allocation failed")
    values = collections.Counter()
    marker = False
    pixmap_marker = False
    ready = False
    started = False
    drained_at = None
    control_window = 0
    control_eid = 0
    last = None
    gaps = []
    try:
        if xcb.xcb_connection_has_error(connection):
            raise SystemExit("cannot connect to the current X11 display")
        ext = c.byref(Extension.in_dll(present, "xcb_present_id"))
        ext_reply = xcb.xcb_get_extension_data(connection, ext)
        if not ext_reply:
            raise SystemExit("X Present extension query failed")
        flags = c.string_at(ext_reply, 12)
        if not flags[8]:
            raise SystemExit("X server does not advertise Present")
        opcode = flags[9]
        eid = xcb.xcb_generate_id(connection)
        def check(cookie, label):
            if err := xcb.xcb_request_check(connection, cookie):
                code = c.string_at(err, 2)[1]
                libc.free(err)
                raise SystemExit(f"{label}: X error {code}")
        check(present.xcb_present_select_input_checked(
            connection, eid, window, COMPLETE_MASK), "Present SelectInput")
        print(f"X Present subscribed: window={window:#x} eid={eid:#x} opcode={opcode}", flush=True)
        # This control emits only a NotifyMSC completion, not a drawable
        # update. It tests subscription/receive even if Mesa emits nothing.
        check(present.xcb_present_notify_msc_checked(connection, window, MARKER, 0, 0, 0),
              "Present NotifyMSC")
        if handshake is not None:
            # Test the exact Pixmap completion kind on a tiny window we
            # own. Never submit a pixmap to, or modify, Desk's drawable.
            roots = xcb.xcb_setup_roots_iterator(xcb.xcb_get_setup(connection))
            for _ in range(screen_index.value):
                xcb.xcb_screen_next(c.byref(roots))
            if roots.rem <= 0 or not roots.data:
                raise SystemExit("no XCB root screen for Pixmap control")
            screen = roots.data.contents
            control_window = xcb.xcb_generate_id(connection)
            control_eid = xcb.xcb_generate_id(connection)
            pixmap = xcb.xcb_generate_id(connection)
            override_redirect = u(1)
            check(xcb.xcb_create_window_checked(
                connection, screen.root_depth, control_window, screen.root,
                4, 4, 24, 24, 0, 1, screen.root_visual, 1 << 9, c.byref(override_redirect)),
                "CreateWindow control")
            check(xcb.xcb_map_window_checked(connection, control_window), "MapWindow control")
            check(xcb.xcb_create_pixmap_checked(connection, screen.root_depth, pixmap,
                                                control_window, 24, 24), "CreatePixmap control")
            check(present.xcb_present_select_input_checked(
                connection, control_eid, control_window, COMPLETE_MASK), "Present SelectInput control")
            check(present.xcb_present_pixmap_checked(
                connection, control_window, pixmap, PIXMAP_MARKER, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, None), "PresentPixmap control")
        xcb.xcb_flush(connection)
        end = time.monotonic() + seconds
        descriptor = xcb.xcb_get_file_descriptor(connection)
        while time.monotonic() < end:
            if handshake is not None:
                if not ready and marker and pixmap_marker:
                    check(xcb.xcb_destroy_window_checked(connection, control_window),
                          "DestroyWindow control")
                    (handshake / "ready").touch()
                    ready = True
                    print(f"ready monotonic_ns={time.monotonic_ns()}", flush=True)
                if ready and not started and (handshake / "replay-start").exists():
                    started = True
                    print(f"replay-start observed monotonic_ns={time.monotonic_ns()}", flush=True)
                if started and drained_at is None and (handshake / "replay-drained").exists():
                    drained_at = time.monotonic()
                    print(f"replay-drained observed monotonic_ns={time.monotonic_ns()}", flush=True)
            if event := xcb.xcb_poll_for_event(connection):
                try:
                    header = c.string_at(event, 8)
                    if header[0] & 0x7f != GENERIC or header[1] != opcode:
                        continue
                    if struct.unpack_from("=I", header, 4)[0] < 2:
                        continue
                    _, _, _, _, evtype, kind, mode, event_id, xid, serial, ust, _, msc = (
                        PRESENT_COMPLETE.unpack(c.string_at(event, PRESENT_COMPLETE.size)))
                    if evtype != COMPLETE_NOTIFY:
                        continue
                    if kind == 0 and xid == control_window and event_id == control_eid                             and serial == PIXMAP_MARKER:
                        pixmap_marker = True
                        print(f"Pixmap control verified: mode={MODES.get(mode, mode)} "
                              f"serial={serial} ust_us={ust} msc={msc}", flush=True)
                        continue
                    if event_id != eid or xid != window:
                        continue
                    if kind == 1 and serial == MARKER:
                        marker = True
                        print(f"NotifyMSC control verified: ust_us={ust} msc={msc}", flush=True)
                    elif kind == 0:
                        what = MODES.get(mode, str(mode))
                        values[what] += 1
                        print(f"pixmap {what}: serial={serial} ust_us={ust} msc={msc}")
                        if mode != 2:
                            if last and ust >= last[0] and msc >= last[1]:
                                gaps.append((ust-last[0], msc-last[1]))
                            last = ust, msc
                finally:
                    libc.free(event)
                continue
            if xcb.xcb_connection_has_error(connection):
                raise SystemExit("X11 connection ended during the experiment")
            now = time.monotonic()
            if drained_at is not None and now - drained_at >= 0.2:
                (handshake / "observed").touch()
                break
            timeout = max(0.0, end - now)
            select.select([descriptor], [], [], min(timeout, 0.02) if handshake else timeout)
    finally:
        xcb.xcb_disconnect(connection)
    print(f"drawable pixmap completions={sum(values.values())} modes={dict(values)}")
    if gaps:
        series = sorted(ust for ust, _ in gaps)
        print(f"inter-completion n={len(gaps)} p95_us={series[(len(series)*95+99)//100-1]} "
              f"max_us={max(series)} msc_gap_counts={dict(collections.Counter(msc for _, msc in gaps))}")
    if not marker:
        raise SystemExit("No matching NotifyMSC control; Pixmap absence is not a valid result")
    if handshake is not None and not (ready and started and (handshake / "observed").exists()):
        raise SystemExit(f"Unverified observation: Pixmap control={pixmap_marker}, "
                         f"replay started={started}, replay drained={drained_at is not None}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xid", type=lambda x: int(x, 0), help="XID printed by the EV diagnostic")
    parser.add_argument("--seconds", type=float, default=3.0)
    parser.add_argument("--handshake", type=Path, help="fresh observer/app handshake directory")
    args = parser.parse_args()
    if not 1 <= args.xid <= 0xffffffff or not 0.1 <= args.seconds <= 30:
        parser.error("use a valid XID and observe for 0.1 to 30 seconds")
    if args.handshake is not None and (
        not args.handshake.is_dir()
        or any((args.handshake / marker).exists()
               for marker in ("ready", "replay-start", "replay-drained", "observed"))
    ):
        parser.error("handshake needs a fresh directory without marker files")
    run(args.xid, args.seconds, args.handshake)
