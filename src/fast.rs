// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! The scope inside the drive: it samples up to 16 000 times per second into
//! its own memory. Decoded from a recording of JMC's program and checked on an
//! iHSV57 with firmware 604. It is set up through these registers only:
//!
//! | Register | Meaning |
//! |---|---|
//! | 08A2 | sampling frequency: 16 kHz / (value + 1), from JMC's `ScopeInit.ini` |
//! | 08A3, 08A4 | signal numbers, low byte first; two 32 bit, two 16 bit slots |
//! | 08A5, 08A6 | trigger level, high word first |
//! | 08A7 | low digit: 1 rising, 2 falling edge; other bits have no known effect |
//! | 08A8 | slot that triggers |
//! | 08A9 | 1 stop, 4 wait for a trigger, 8 pass on single live values |
//! | 08AC | reading six registers takes the next sample out of the memory |
//! | 07E4 | bit 5 is set when a capture is complete |

use crate::modbus::{Error, Master};
use std::time::Duration;

pub const SETUP: u16 = 0x08A2;
pub const RUN: u16 = 0x08A9;
pub const DATA: u16 = 0x08AC;
pub const STATUS: u16 = 0x07E4;
pub const READY: u16 = 0x20;
pub const STOP: u16 = 1;
/// Samples per capture, and how many of them come before the trigger.
pub const SAMPLES: usize = 1000;
pub const BEFORE: usize = 200;
/// Samples per request, as in JMC's program.
const CHUNK: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// Slots 0 and 1 hold 32 bit values, slots 2 and 3 only 16 bit.
    pub signals: [u8; 4],
    pub trigger_slot: u8,
    /// In raw units of the triggering signal.
    pub level: i32,
    pub rising: bool,
    /// Sample time in steps of 1/16 ms, at least 1.
    pub step: u16,
}

/// The drive looks for a trigger only after this many samples. With the 800
/// after the trigger this gives the measured times: 1800 samples from start to
/// ready, within 3 % from 1 to 57 s.
pub const FILL: usize = 1000;

pub fn sample_time(step: u16) -> f64 {
    f64::from(step) / 16_000.0
}

impl Setup {
    pub fn registers(&self) -> [u16; 8] {
        let [a, b, c, d] = self.signals;
        let level = self.level as u32;
        [
            self.step.max(1) - 1,
            u16::from_le_bytes([a, b]),
            u16::from_le_bytes([c, d]),
            (level >> 16) as u16,
            level as u16,
            // The upper digits are those of JMC's program.
            0x0320 | if self.rising { 1 } else { 2 },
            u16::from(self.trigger_slot),
            4,
        ]
    }

    pub fn from_registers(r: &[u16; 8]) -> Self {
        let ([a, b], [c, d]) = (r[1].to_le_bytes(), r[2].to_le_bytes());
        Self {
            signals: [a, b, c, d],
            trigger_slot: (r[6] & 3) as u8,
            level: (u32::from(r[3]) << 16 | u32::from(r[4])) as i32,
            rising: r[5] & 0xF == 1,
            step: r[0] + 1,
        }
    }
}

pub fn encode(row: [i32; 4]) -> [u16; 6] {
    let [a, b, c, d] = row;
    let (a, b) = (a as u32, b as u32);
    [
        (a >> 16) as u16,
        a as u16,
        (b >> 16) as u16,
        b as u16,
        c as u16,
        d as u16,
    ]
}

fn decode(w: &[u16; 6]) -> [i32; 4] {
    let wide = |h: u16, l: u16| (u32::from(h) << 16 | u32::from(l)) as i32;
    let narrow = |v: u16| i32::from(v as i16);
    [
        wide(w[0], w[1]),
        wide(w[2], w[3]),
        narrow(w[4]),
        narrow(w[5]),
    ]
}

/// A capture in progress.
pub struct Capture {
    waiting: bool,
    rows: Vec<[i32; 4]>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Waiting,
    /// The next samples, to show them before the rest arrives.
    Reading(Vec<[i32; 4]>),
    /// All samples.
    Done(Vec<[i32; 4]>),
}

impl Capture {
    pub fn arm(master: &mut Master, setup: &Setup) -> Result<Self, Error> {
        master.write(RUN, STOP)?;
        // Pause as in JMC's program.
        std::thread::sleep(Duration::from_millis(60));
        master.write_many(SETUP, &setup.registers())?;
        Ok(Self {
            waiting: true,
            rows: Vec::with_capacity(SAMPLES),
        })
    }

    /// The drive is not handing over samples yet.
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    pub fn step(&mut self, master: &mut Master) -> Result<Progress, Error> {
        if self.waiting {
            self.waiting = master.read_retry(STATUS, 1)?[0] & READY == 0;
            if self.waiting {
                std::thread::sleep(Duration::from_millis(20));
                return Ok(Progress::Waiting);
            }
        }
        // Never repeated: a second read would return later samples.
        let words = master.read(DATA, (CHUNK * 6) as u16)?;
        let new: Vec<_> = words.as_chunks::<6>().0.iter().map(decode).collect();
        self.rows.extend(&new);
        if self.rows.len() < SAMPLES {
            return Ok(Progress::Reading(new));
        }
        master.write(RUN, STOP)?;
        Ok(Progress::Done(std::mem::take(&mut self.rows)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two requests of JMC's program from the recording.
    #[test]
    fn matches_the_recording() {
        let rising = Setup {
            signals: [8, 4, 6, 7],
            trigger_slot: 2,
            level: 50,
            rising: true,
            step: 1,
        };
        assert_eq!(
            rising.registers(),
            [0, 0x0408, 0x0706, 0, 0x32, 0x0321, 2, 4]
        );
        let falling = Setup {
            level: 100,
            rising: false,
            ..rising
        };
        assert_eq!(
            falling.registers(),
            [0, 0x0408, 0x0706, 0, 0x64, 0x0322, 2, 4]
        );
        let odd = Setup {
            level: -23,
            step: 7,
            trigger_slot: 3,
            ..falling
        };
        assert_eq!(Setup::from_registers(&odd.registers()), odd);
        assert_eq!(
            decode(&[0, 9, 0xFFFF, 0xFE0E, 0xFD58, 0x00CA]),
            [9, -498, -680, 202]
        );
        let row = [-70000, 70000, -5, 300];
        assert_eq!(decode(&encode(row)), row);
    }
}
