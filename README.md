<!--
SPDX-FileCopyrightText: 2026 Robin Petereit
SPDX-License-Identifier: Apache-2.0
-->
# JMC Servo Tool

A small desktop program for setting up JMC servo drives. You can read and change
the drive's parameters, and watch in a plot what the motor makes of them.

![Change a parameter, watch live values, capture a move and zoom in](assets/demo.gif)

> [!WARNING]
> **Use this at your own risk.** It is an unofficial tool, not made or supported
> by JMC, and comes without any warranty. Wrong parameters can make a motor move
> unexpectedly, injure people, and damage the drive or the machine. Save the
> drive's parameters first, keep clear of the machine, and have the emergency
> stop within reach.

## Getting started

You need a JMC servo, for example the
[iHSV57 with 140 W from Rocketronics](https://www.rocketronics.de/shop/de/jmc-servomotor-140w-ihsv57-30-14-36-21-38.html),
an RS232 adapter for it, and [Rust](https://rustup.rs). Then run:

```
cargo run --release
```

On the first start, the tool asks for JMC's drive definitions. They belong to
JMC, so they are not included here. The tool can download them as part of
[JMC's own program](https://www.rocketronics.de/download/datasheet/iHSV/JmcServoStepperPcControl.zip)
from the dealer Rocketronics, or use a copy you already have.

Press Connect, and it finds the adapter and the right baud rate by itself. No
drive at hand? Choose "Simulated drive" and have a look around.

## Tuning a drive

Drag the Parameters tab next to the plot, so you can change a value and see
right away what it does.

There are two ways to plot. **Live values** shows any signals for as long as you
like, but slowly. **Fast capture** lets the drive record a short move itself, up
to 16,000 times per second, which shows vibrations that live values miss.

To see whether a change helped, press "Keep as reference" and repeat the same
move. The old curves stay in the background, and the tool shows how much the
errors went up or down.

## What works

The tool is made for the iHSV V6 (JMC family 513). Reading and plotting work on a
real iHSV57 with firmware 604. Writing has only been tested with the simulated
drive so far. Other JMC drives load, but some of their entries are missing.
Showing the drive's active alarm is still to come.

## License

[Apache 2.0](LICENSE), see also [NOTICE](NOTICE).
