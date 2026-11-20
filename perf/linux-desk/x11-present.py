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

PRESENT_COMPLETE = struct.Struct("=BBHIHBBIIIQIQ")
MARKER = 0x45565452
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


def run(window, seconds):
    p, i, u, q = c.c_void_p, c.c_int, c.c_uint32, c.c_uint64
    class Cookie(c.Structure):
        _fields_ = [("sequence", u)]

    class Extension(c.Structure):
        _fields_ = [("name", c.c_char_p), ("global_id", i)]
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
    })
    present = library("libxcb-present.so.0", {
        "xcb_present_select_input_checked": (Cookie, [p, u, u, u]),
        "xcb_present_notify_msc_checked": (Cookie, [p, u, u, q, q, q]),
    })
    libc = library("libc.so.6", {"free": (None, [p])})
    connection = xcb.xcb_connect(None, None)
    if not connection:
        raise SystemExit("xcb_connect allocation failed")
    values = collections.Counter()
    marker = False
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
        xcb.xcb_flush(connection)
        end = time.monotonic() + seconds
        descriptor = xcb.xcb_get_file_descriptor(connection)
        while time.monotonic() < end:
            if event := xcb.xcb_poll_for_event(connection):
                try:
                    header = c.string_at(event, 8)
                    if header[0] & 0x7f != GENERIC or header[1] != opcode:
                        continue
                    if struct.unpack_from("=I", header, 4)[0] < 2:
                        continue
                    _, _, _, _, evtype, kind, mode, event_id, xid, serial, ust, _, msc = (
                        PRESENT_COMPLETE.unpack(c.string_at(event, PRESENT_COMPLETE.size)))
                    if evtype != COMPLETE_NOTIFY or event_id != eid or xid != window:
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
            select.select([descriptor], [], [], max(0.0, end-time.monotonic()))
    finally:
        xcb.xcb_disconnect(connection)
    print(f"drawable pixmap completions={sum(values.values())} modes={dict(values)}")
    if gaps:
        series = sorted(ust for ust, _ in gaps)
        print(f"inter-completion n={len(gaps)} p95_us={series[(len(series)*95+99)//100-1]} "
              f"max_us={max(series)} msc_gap_counts={dict(collections.Counter(msc for _, msc in gaps))}")
    if not marker:
        raise SystemExit("No matching control event; Pixmap absence is not a valid result")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xid", type=lambda x: int(x, 0), help="XID printed by the EV diagnostic")
    parser.add_argument("--seconds", type=float, default=3.0)
    args = parser.parse_args()
    if not 1 <= args.xid <= 0xffffffff or not 0.1 <= args.seconds <= 30:
        parser.error("use a valid XID and observe for 0.1 to 30 seconds")
    run(args.xid, args.seconds)
