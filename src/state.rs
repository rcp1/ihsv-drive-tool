// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Motor on and off, and the active alarms. Decoded from a recording of JMC's
//! program with an iHSV57, firmware 604:
//!
//! | Register | Meaning |
//! |---|---|
//! | 07D0 | 1 switches the motor off, 0 back on |
//! | 07D1 | writing 1 clears the alarms |
//! | 07E4 | bit 1 is set while the motor is off |
//! | 07E5 | bit 3 is set while the motor is on |
//! | 07E9 to 07EF | one bit per alarm, named in JMC's `WarnConfig` files |

use crate::modbus::{Error, Master};
use std::time::Duration;

pub const MOTOR_OFF: u16 = 0x07D0;
pub const CLEAR: u16 = 0x07D1;
pub const STATUS: u16 = 0x07E4;
pub const OFF_BIT: u16 = 1 << 1;
pub const ON_BIT: u16 = 1 << 3;
/// 2025 in decimal, which is `Register25` in JMC's files.
pub const ALARMS: u16 = 0x07E9;
pub const ALARM_WORDS: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveState {
    pub status: [u16; 2],
    pub alarms: [u16; ALARM_WORDS],
}

impl DriveState {
    pub fn read(master: &mut Master) -> Result<Self, Error> {
        // Two requests, as in JMC's program.
        let status = master.read(STATUS, 2)?;
        let words = master.read(ALARMS, ALARM_WORDS as u16)?;
        let mut alarms = [0; ALARM_WORDS];
        alarms.copy_from_slice(&words);
        Ok(Self {
            status: [status[0], status[1]],
            alarms,
        })
    }

    /// Nothing if the two status bits contradict each other.
    pub fn motor_on(&self) -> Option<bool> {
        let off = self.status[0] & OFF_BIT != 0;
        let on = self.status[1] & ON_BIT != 0;
        (on != off).then_some(on)
    }

    /// Register and bit of every active alarm.
    pub fn active(&self) -> impl Iterator<Item = (u16, u8)> + '_ {
        (ALARMS..).zip(self.alarms).flat_map(|(register, word)| {
            (0..16)
                .filter(move |bit| word >> bit & 1 != 0)
                .map(move |bit| (register, bit))
        })
    }
}

/// Reads the state until it is as wanted, for at most half a second.
fn settle(master: &mut Master, done: impl Fn(&DriveState) -> bool) -> Result<DriveState, Error> {
    let mut tries = 0;
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let state = DriveState::read(master);
        tries += 1;
        if tries >= 10 || state.as_ref().is_ok_and(&done) {
            return state;
        }
    }
}

/// What happened, and the state afterwards if the drive told it.
pub type Outcome = (Result<&'static str, String>, Option<DriveState>);

pub fn switch_motor(master: &mut Master, on: bool) -> Outcome {
    let mut sent = master.write(MOTOR_OFF, u16::from(!on));
    // Switching off is safe to repeat, and worth it.
    for _ in 0..2 {
        if !on && sent.is_err() {
            sent = master.write(MOTOR_OFF, 1);
        }
    }
    let state = settle(master, |s| s.motor_on() == Some(on));
    let result = match (&state, sent) {
        (Ok(s), _) if s.motor_on() == Some(on) => Ok(if on {
            "Motor switched on"
        } else {
            "Motor switched off"
        }),
        (_, Err(e)) => Err(format!("Switching the motor failed: {e}")),
        (Err(e), _) => Err(format!("The motor may have switched, but no answer: {e}")),
        (Ok(_), _) if on => Err(
            "The drive did not switch the motor on. Check for an alarm and the enable input".into(),
        ),
        (Ok(_), _) => Err("The drive did not switch the motor off".into()),
    };
    (result, state.ok())
}

pub fn clear_alarms(master: &mut Master) -> Outcome {
    let sent = master.write(CLEAR, 1);
    let state = settle(master, |s| s.active().next().is_none());
    let result = match (&state, sent) {
        (_, Err(e)) => Err(format!("Clearing the alarms failed: {e}")),
        (Err(e), _) => Err(format!("No answer after clearing the alarms: {e}")),
        (Ok(s), _) if s.active().next().is_some() => Err(
            "An alarm is still active. Remove its cause; some need the drive's power switched off and on".into(),
        ),
        _ => Ok("Alarms cleared"),
    };
    (result, state.ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimDrive;

    /// Values from the recording.
    #[test]
    fn motor_state() {
        let motor = |status| {
            DriveState {
                status,
                alarms: [0; ALARM_WORDS],
            }
            .motor_on()
        };
        assert_eq!(motor([0x0841, 0x0008]), Some(true));
        assert_eq!(motor([0x0843, 0x0000]), Some(false));
        assert_eq!(motor([0x0841, 0x0000]), None);
        assert_eq!(motor([0x0843, 0x0008]), None);
    }

    #[test]
    fn switches_and_clears() {
        let mut sim = SimDrive::new([]);
        sim.alarms[2] = 1 << 11;
        sim.alarms[6] = 1;
        let mut master = Master::new(Box::new(sim), 1, Duration::from_millis(100));
        let state = DriveState::read(&mut master).unwrap();
        assert_eq!(state.active().collect::<Vec<_>>(), [(2027, 11), (2031, 0)]);
        for on in [false, true] {
            let (result, state) = switch_motor(&mut master, on);
            result.unwrap();
            assert_eq!(state.unwrap().motor_on(), Some(on));
        }
        let (result, state) = clear_alarms(&mut master);
        assert_eq!(result, Ok("Alarms cleared"));
        assert_eq!(state.unwrap().active().count(), 0);
    }

    #[test]
    fn reports_a_drive_that_does_not_obey() {
        let mut sim = SimDrive::new([]);
        sim.alarms[0] = 1;
        sim.stuck = vec![MOTOR_OFF, CLEAR];
        let mut master = Master::new(Box::new(sim), 1, Duration::from_millis(100));
        assert!(switch_motor(&mut master, false).0.is_err());
        assert!(clear_alarms(&mut master).0.is_err());
    }
}
