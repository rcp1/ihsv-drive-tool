// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! A simulated drive that speaks Modbus RTU, for tests and trying the program.

use crate::fast;
use crate::modbus::{Transport, crc16, with_crc};
use crate::state;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::time::Instant;

pub struct SimDrive {
    regs: HashMap<u16, u16>,
    slave: u8,
    start: Instant,
    out: VecDeque<u8>,
    /// Registers that acknowledge a write but keep their old value.
    pub stuck: Vec<u16>,
    /// Writing the first register sets the second one to the same value.
    pub linked: Option<(u16, u16)>,
    /// Longest read the drive accepts.
    pub max_read: u16,
    /// Active alarm bits.
    pub alarms: [u16; state::ALARM_WORDS],
    motor_off: bool,
    scope: [u16; 8],
    /// When the capture is complete, and its samples.
    capture: Option<(f64, VecDeque<[i32; 4]>)>,
}

impl SimDrive {
    pub fn new(regs: impl IntoIterator<Item = (u16, u16)>) -> Self {
        Self {
            regs: regs.into_iter().collect(),
            slave: 1,
            start: Instant::now(),
            out: VecDeque::new(),
            stuck: Vec::new(),
            linked: None,
            max_read: 125,
            alarms: [0; state::ALARM_WORDS],
            motor_off: false,
            scope: [0; 8],
            capture: None,
        }
    }

    /// Back and forth moves: 0.4 s ramp, 0.6 s constant, 0.4 s ramp, 0.6 s rest.
    fn motion(t: f64) -> (f64, f64) {
        const RPM: f64 = 1500.0;
        let phase = t.rem_euclid(4.0);
        let dir = if phase < 2.0 { 1.0 } else { -1.0 };
        match phase % 2.0 {
            p if p < 0.4 => (dir * RPM * p / 0.4, dir * 90.0),
            p if p < 1.0 => (dir * RPM, dir * 12.0),
            p if p < 1.4 => (dir * RPM * (1.4 - p) / 0.4, dir * -75.0),
            _ => (0.0, 0.0),
        }
    }

    /// Raw value of a fast scope signal.
    fn signal(id: u8, t: f64) -> i32 {
        let (rpm, torque) = Self::motion(t);
        let ripple = (t * 2500.0).sin();
        (match id {
            0 | 1 => rpm * 40.0,
            2 => rpm / 100.0 + 2.0 * ripple,
            4 | 36 => rpm * 5.0,
            5 | 6 => (rpm + 4.0 * ripple) * 5.0,
            7 => torque * 10.0,
            8 => (torque + 3.0 * ripple) * 10.0,
            35 => 36.0,
            _ => 0.0,
        }) as i32
    }

    fn arm(&mut self) {
        let setup = fast::Setup::from_registers(&self.scope);
        let dt = fast::sample_time(setup.step);
        let start = self.start.elapsed().as_secs_f64();
        let source = setup.signals[usize::from(setup.trigger_slot)];
        let at = |n: usize| start + n as f64 * dt;
        // The movement repeats every 4 s, so a later trigger never comes.
        let last = fast::BEFORE + (4.5 / dt) as usize;
        let hit = (fast::BEFORE..last).find(|n| {
            let (a, b) = (
                Self::signal(source, at(n - 1)),
                Self::signal(source, at(*n)),
            );
            if setup.rising {
                a < setup.level && b >= setup.level
            } else {
                a > setup.level && b <= setup.level
            }
        });
        self.capture = hit.map(|n| {
            let first = n - fast::BEFORE;
            let rows = (first..first + fast::SAMPLES)
                .map(|i| setup.signals.map(|s| Self::signal(s, at(i))))
                .collect();
            (at(first + fast::SAMPLES), rows)
        });
    }

    fn write_register(&mut self, address: u16, value: u16) -> bool {
        if let Some(r) = address
            .checked_sub(fast::SETUP)
            .and_then(|i| self.scope.get_mut(usize::from(i)))
        {
            *r = value;
            if address == fast::RUN {
                self.capture = None;
                if value == 4 {
                    self.arm();
                }
            }
            return true;
        }
        if [state::MOTOR_OFF, state::CLEAR].contains(&address) {
            if self.stuck.contains(&address) {
                return true;
            }
            if address == state::MOTOR_OFF {
                self.motor_off = value == 1;
            } else if value == 1 {
                self.alarms = Default::default();
            }
            return true;
        }
        if let Some((_, second)) = self.linked.filter(|l| l.0 == address) {
            self.regs.insert(second, value);
        }
        if !self.regs.contains_key(&address) {
            return false;
        }
        if !self.stuck.contains(&address) {
            self.regs.insert(address, value);
        }
        true
    }

    fn live(&self, address: u16) -> Option<u16> {
        let t = self.start.elapsed().as_secs_f64();
        let (rpm, torque) = if self.motor_off {
            (0.0, 0.0)
        } else {
            Self::motion(t)
        };
        let ripple = (t * 311.0).sin();
        let wide = |v: f64, low: bool| {
            let v = v as i32 as u32;
            if low { v as u16 } else { (v >> 16) as u16 }
        };
        let word = |v: f64| v.round() as i16 as u16;
        let error = rpm / 100.0 + 2.0 * ripple;
        Some(match address {
            0x0834..=0x0837 | 0x083A..=0x083D => wide(rpm * 40.0, address % 2 == 1),
            0x0838 | 0x0839 | 0x083E | 0x083F => wide(error, address % 2 == 1),
            0x0840 => word(rpm.abs() * 4000.0 / 60_000.0 * 10.0),
            0x0841 => word(rpm),
            0x0842 => word(rpm + 4.0 * ripple),
            0x0843 => word(torque * 10.0),
            0x0844 => word((torque + 3.0 * ripple) * 10.0),
            state::STATUS => {
                let ready = self.capture.as_ref().is_some_and(|c| t >= c.0);
                let ready = if ready { fast::READY } else { 0 };
                let off = if self.motor_off { state::OFF_BIT } else { 0 };
                0x0841 | ready | off
            }
            0x07E5 if self.motor_off => 0,
            0x07E5 => state::ON_BIT,
            state::ALARMS..=0x07EF => self.alarms[usize::from(address - state::ALARMS)],
            0x0866 => 512,
            0x0867 | 0x0869 => 604,
            0x0868 | 0x086A => 0,
            0x0850 => 36,
            0x0851 => 41,
            0x0845..=0x0859 => 0,
            _ => return None,
        })
    }

    fn answer(&mut self, req: &[u8]) -> Option<Vec<u8>> {
        let end = req.len().checked_sub(2)?;
        if req.len() < 8 || req[0] != self.slave || crc16(&req[..end]).to_le_bytes() != req[end..] {
            return None;
        }
        let address = u16::from_be_bytes([req[2], req[3]]);
        let arg = u16::from_be_bytes([req[4], req[5]]);
        let refuse = |code| Some(vec![req[0], req[1] | 0x80, code]);
        match req[1] {
            3 if arg == 0 || arg > self.max_read => refuse(3),
            3 if address == fast::DATA && arg.is_multiple_of(6) => {
                let mut reply = vec![req[0], 3, (arg * 2) as u8];
                for _ in 0..arg / 6 {
                    let row = self.capture.as_mut().and_then(|c| c.1.pop_front());
                    let words = fast::encode(row.unwrap_or_default());
                    reply.extend(words.iter().flat_map(|w| w.to_be_bytes()));
                }
                Some(reply)
            }
            3 => {
                let mut reply = vec![req[0], 3, (arg * 2) as u8];
                for a in address..address.saturating_add(arg) {
                    match self.live(a).or_else(|| self.regs.get(&a).copied()) {
                        Some(v) => reply.extend(v.to_be_bytes()),
                        None => return refuse(2),
                    }
                }
                Some(reply)
            }
            6 if self.write_register(address, arg) => Some(req[..6].to_vec()),
            6 => refuse(2),
            16 => {
                let words = req[7..end].as_chunks::<2>().0;
                let ok = (address..)
                    .zip(words)
                    .all(|(a, w)| self.write_register(a, u16::from_be_bytes(*w)));
                if ok {
                    Some(req[..6].to_vec())
                } else {
                    refuse(2)
                }
            }
            _ => refuse(1),
        }
    }
}

impl Read for SimDrive {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.out.read(buf)
    }
}

impl Write for SimDrive {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // About the time a USB adapter and drive need for one exchange.
        std::thread::sleep(std::time::Duration::from_millis(8));
        if let Some(reply) = self.answer(buf) {
            self.out.extend(with_crc(reply));
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Transport for SimDrive {
    fn discard_input(&mut self) -> io::Result<()> {
        self.out.clear();
        Ok(())
    }
}
