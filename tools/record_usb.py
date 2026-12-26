#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Robin Petereit
# SPDX-License-Identifier: Apache-2.0

"""Record the USB traffic of one serial adapter, and of nothing else.

Usage: sudo python3 record_usb.py OUTPUT.pcap [VENDOR:PRODUCT]
Type a note and press Enter to mark a step. Ctrl+C stops.
"""
import glob
import os
import select
import struct
import subprocess
import sys
import time

HEADER = struct.Struct("=QBBBBHccqiiII8s")  # struct mon_bin_hdr, 48 bytes


def adapters(vendor, product):
    """(bus, address) of every connected adapter with this id."""
    found = set()
    for d in glob.glob("/sys/bus/usb/devices/*"):
        try:
            v, p, bus, dev = (open(f"{d}/{n}").read().strip() for n in ("idVendor", "idProduct", "busnum", "devnum"))
        except OSError:
            continue
        if (v, p) == (vendor, product):
            found.add((int(bus), int(dev)))
    return found


class Recorder:
    def __init__(self, out, notes, find):
        self.out, self.notes, self.find = out, notes, find
        self.wanted, self.checked = find(), time.monotonic()
        self.sent = self.received = 0
        # Link type 189: Linux USB with the 48 byte header.
        out.write(struct.pack("=IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 262144, 189))

    def refresh(self):
        # The address changes when the adapter is replugged.
        if time.monotonic() - self.checked > 0.5:
            self.wanted, self.checked = self.find(), time.monotonic()

    def event(self, raw):
        if len(raw) < HEADER.size:
            return
        _, kind, xfer, ep, dev, bus, _, _, sec, usec, _, _, cap, _ = HEADER.unpack_from(raw)
        if (bus, dev) not in self.wanted:
            return
        raw = raw[: HEADER.size + cap]
        self.out.write(struct.pack("=IIII", sec & 0xFFFFFFFF, usec, len(raw), len(raw)) + raw)
        if xfer == 3 and cap:
            if ep & 0x80 and kind == ord("C"):
                # FTDI puts two status bytes in front of every 64 byte packet.
                self.received += cap - 2 * ((cap + 63) // 64)
            elif not ep & 0x80 and kind == ord("S"):
                self.sent += cap

    def note(self, text):
        self.notes.write(f"{time.time():.6f}\t{text}\n")
        self.notes.flush()


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    path = sys.argv[1]
    vendor, product = (sys.argv[2] if len(sys.argv) > 2 else "0403:6001").split(":")
    if os.geteuid() != 0:
        sys.exit("Run with sudo: only root may record USB traffic.")
    if os.path.exists(path):
        sys.exit(f"{path} exists already. Choose another name.")
    find = lambda: adapters(vendor, product)
    now = find()
    if not now:
        sys.exit(f"No USB adapter {vendor}:{product} found.")
    subprocess.run(["modprobe", "usbmon"], check=True)
    bus = min(now)[0]
    device = f"/dev/usbmon{bus}"
    for _ in range(20):
        if os.path.exists(device):
            break
        time.sleep(0.1)
    fd = os.open(device, os.O_RDONLY | os.O_NONBLOCK)
    with open(path, "xb") as out, open(path + ".notes.txt", "x") as notes:
        for f in (out, notes):
            if "SUDO_UID" in os.environ:
                os.fchown(f.fileno(), int(os.environ["SUDO_UID"]), int(os.environ["SUDO_GID"]))
        rec = Recorder(out, notes, find)
        print(f"Recording adapter {vendor}:{product} on USB bus {bus}. Notes: type and press Enter. Stop: Ctrl+C.")
        shown, inputs = 0.0, [fd, sys.stdin]
        try:
            while True:
                ready, _, _ = select.select(inputs, [], [], 0.5)
                rec.refresh()
                if sys.stdin in ready:
                    line = sys.stdin.readline()
                    if not line:
                        inputs.remove(sys.stdin)
                    elif line.strip():
                        rec.note(line.strip())
                        print(f"  noted: {line.strip()}")
                if fd in ready:
                    try:
                        for _ in range(2000):
                            rec.event(os.read(fd, 1 << 20))
                    except BlockingIOError:
                        pass
                if time.monotonic() - shown > 1:
                    shown = time.monotonic()
                    out.flush()
                    print(f"\r  sent {rec.sent}, received {rec.received} bytes   ", end="", flush=True)
        except KeyboardInterrupt:
            pass
        print(f"\nSaved {path}: sent {rec.sent}, received {rec.received} bytes.")


if __name__ == "__main__":
    main()
