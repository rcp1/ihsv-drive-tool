<!--
SPDX-FileCopyrightText: 2026 Robin Petereit
SPDX-License-Identifier: Apache-2.0
-->
# JMC Servo Tool

Linux program to edit the parameters of JMC servo drives and plot live values.

![Change a parameter, watch live values, capture a move and zoom in](assets/demo.gif)

> [!WARNING]
> **Use this at your own risk.** It is an unofficial tool, not made or supported
> by JMC, and comes without any warranty. Wrong parameters can make a motor move
> unexpectedly, injure people, and damage the drive or the machine. Save the
> drive's parameters first, keep clear of the machine, and have the emergency
> stop within reach.

**Needs:** Rust, an RS232 adapter, and the drive definitions from JMC's own
program. They belong to JMC, so they are not part of this project. The first
start asks for them, later they are under Options: the tool downloads
[JMC's program](https://www.rocketronics.de/download/datasheet/iHSV/JmcServoStepperPcControl.zip)
from the dealer Rocketronics and keeps only the definitions, or it uses a folder
you already have.

**Start:** `cargo run --release`, press Connect. It finds the adapter, baud
rate and parity by itself; everything else is under Options. The port
"Simulated drive" works without hardware. Drag a tab to put parameters beside
the plot or into their own window.

**Status**
- Made for iHSV V6 (JMC family 513). Reading and the fast capture work on an
  iHSV57 with firmware 604. Writing is tested with the simulated drive only.
- Other families load, but some entries are left out.
- The active alarm is not supported yet.

**Plot:** "Live values" polls any channels slowly. "Fast capture" uses the
drive's own memory: four signals, 1000 samples, up to 16 kHz. How it
works is described in `src/fast.rs`. Position, speed and torque have their own
plots with a common time axis. Each signal has its units per division and bias,
set by hand or automatically.

**Compare:** "Keep as reference" leaves a triggered picture faintly behind the
next ones, with peak and RMS of errors and torques before and after, and the
parameters changed in between. Repeat the same move, and trigger on a command
rather than on a noisy feedback.

**One program at a time:** disconnect the adapter from a virtual machine first.
Sharing the port loses data and has crashed VMware.

**Safety:** nothing is written without confirmation. Each value is read back,
and writing stops at the first problem. Motor and factory data are
locked, and changing them needs extra consent. Save the
parameters before changing them.

**Record** what JMC's program sends, for decoding:
`sudo python3 tools/record_usb.py FILE.pcap`.

**Verify:** `cargo test`. It needs the definitions: downloaded with the tool, or
`JMC_FILES=FOLDER`. With a drive, reading only:
`JMC_PORT=/dev/ttyUSB0 cargo test --test real_drive -- --nocapture`. Window pictures end up in `target/shots`.

**Animation above:** simulated drive, made by `tools/record_demo.sh`.

**License:** [Apache 2.0](LICENSE), see also [NOTICE](NOTICE). Not affiliated with JMC.
