// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Background thread that owns the serial port.

use crate::fast;
use crate::modbus::{Error, Master, Transport};
use crate::model::Channel;
use crate::scope::Sample;
use crate::state::{self, DriveState};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// Registers per request. Longer requests are split if the drive refuses them.
const BLOCK: u16 = 16;
/// Unselected registers between two live channels worth reading along.
const GAP: u16 = 8;
/// JMC's program reads these five registers first. An iHSV57 V604 answers
/// 512, 604, 0, 604, 0. The first number does not tell iHSV from other servos.
pub const IDENTITY: u16 = 0x0866;

#[derive(Debug, Clone)]
pub struct SerialConfig {
    pub port: String,
    pub baud: u32,
    pub parity: serialport::Parity,
    pub slave: u8,
}

pub enum Command {
    Connect(SerialConfig),
    /// Tries these line settings until a drive answers. Only reads.
    Find {
        port: String,
        slave: u8,
        tries: Vec<(u32, serialport::Parity)>,
    },
    /// Any other link, such as the simulated drive.
    Attach(Box<dyn Transport>, u8),
    Disconnect,
    Read(Vec<u16>),
    Write(Vec<(u16, u16)>),
    /// Live channels to poll. An empty list stops polling.
    Monitor(Vec<Channel>),
    /// All values for the list, refreshed a few times per second beside the
    /// polling. An empty list ends it.
    Overview(Vec<Channel>),
    /// One capture with the scope inside the drive. Replaces live polling.
    Capture(fast::Setup),
    StopCapture,
    /// From now on tell motor state and alarms about twice per second.
    Watch,
    Motor(bool),
    ClearAlarms,
}

#[derive(Debug)]
pub enum Event {
    Searching(String),
    /// A drive answered with these line settings. Sent before `Connected`.
    Found {
        baud: u32,
        parity: serialport::Parity,
    },
    /// The firmware number is missing if the drive does not tell it.
    Connected {
        firmware: Option<u16>,
    },
    Disconnected,
    Values(Vec<(u16, u16)>),
    Progress(usize, usize),
    ReadDone {
        failed: Vec<(u16, String)>,
    },
    /// Written and read back with the same value.
    Written(u16, u16),
    WriteDone {
        error: Option<String>,
    },
    Sample(Sample),
    /// Values by register. Empty if the drive did not answer.
    Overview(Vec<(u16, f64)>),
    Fast(fast::Progress),
    /// Missing if the drive did not answer.
    State(Option<DriveState>),
    /// Result of switching the motor or clearing the alarms.
    Switched(Result<&'static str, String>),
    Error(String),
}

pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
}

impl Worker {
    /// `notify` is called after every event, for example to redraw a window.
    pub fn spawn(notify: impl Fn() + Send + 'static) -> Self {
        let (commands, rx) = channel();
        let (tx, events) = channel();
        std::thread::spawn(move || {
            State {
                tx,
                notify: Box::new(notify),
                master: None,
                channels: Vec::new(),
                overview: Vec::new(),
                overview_due: Instant::now(),
                state_due: None,
                start: Instant::now(),
                misses: 0,
                capture: None,
            }
            .run(&rx);
        });
        Self { commands, events }
    }
}

struct State {
    tx: Sender<Event>,
    notify: Box<dyn Fn() + Send>,
    master: Option<Master>,
    channels: Vec<Channel>,
    overview: Vec<Channel>,
    overview_due: Instant,
    /// Next look at motor and alarms, if wanted.
    state_due: Option<Instant>,
    start: Instant,
    misses: u32,
    capture: Option<fast::Capture>,
}

/// Groups sorted addresses into (start, count) requests.
fn blocks(mut spans: Vec<(u16, u16)>, gap: u16, longest: u16) -> Vec<(u16, u16)> {
    spans.sort_unstable();
    let mut out: Vec<(u16, u16)> = Vec::new();
    for (address, words) in spans {
        if let Some((start, count)) = out.last_mut() {
            let end = u32::from(*start) + u32::from(*count);
            let new_end = (u32::from(address) + u32::from(words)).max(end);
            if u32::from(address) <= end + u32::from(gap)
                && new_end - u32::from(*start) <= u32::from(longest)
            {
                *count = (new_end - u32::from(*start)) as u16;
                continue;
            }
        }
        out.push((address, words));
    }
    out
}

impl State {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        (self.notify)();
    }

    fn run(mut self, rx: &Receiver<Command>) {
        loop {
            let polling =
                self.master.is_some() && (self.capture.is_some() || !self.channels.is_empty());
            let command = if polling {
                rx.recv_timeout(Duration::ZERO)
            } else if let Some(due) = self.next_due() {
                rx.recv_timeout(due.saturating_duration_since(Instant::now()))
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match command {
                Ok(c) => self.handle(c),
                Err(RecvTimeoutError::Timeout) if self.state_is_due() => self.read_state(),
                Err(RecvTimeoutError::Timeout) if self.capture.is_some() => self.capture_step(),
                Err(RecvTimeoutError::Timeout)
                    if !self.overview.is_empty() && Instant::now() >= self.overview_due =>
                {
                    self.read_overview();
                }
                Err(RecvTimeoutError::Timeout) if self.channels.is_empty() => {}
                Err(RecvTimeoutError::Timeout) => self.poll(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn next_due(&self) -> Option<Instant> {
        self.master.as_ref()?;
        let overview = (!self.overview.is_empty()).then_some(self.overview_due);
        overview.into_iter().chain(self.state_due).min()
    }

    fn state_is_due(&self) -> bool {
        // Nothing gets between the samples of a finished capture.
        self.capture.as_ref().is_none_or(fast::Capture::is_waiting)
            && self.state_due.is_some_and(|due| Instant::now() >= due)
    }

    fn read_state(&mut self) {
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let state = DriveState::read(master).ok();
        self.tell_state(state);
    }

    fn tell_state(&mut self, state: Option<DriveState>) {
        // Rarer while measuring, because every read delays the next sample.
        let pause = if self.channels.is_empty() && state.is_some() {
            500
        } else {
            1000
        };
        self.state_due = Some(Instant::now() + Duration::from_millis(pause));
        self.send(Event::State(state));
    }

    fn switch(&mut self, action: impl FnOnce(&mut Master) -> state::Outcome) {
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let (result, state) = action(master);
        self.tell_state(state);
        self.send(Event::Switched(result));
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Connect(cfg) => {
                self.master = None;
                let port = serialport::new(&cfg.port, cfg.baud)
                    .parity(cfg.parity)
                    .timeout(Duration::from_millis(20))
                    .open();
                match port {
                    Ok(p) => self.attach(Box::new(p), cfg.slave),
                    Err(e) => {
                        self.send(Event::Error(format!("Cannot open {}: {e}", cfg.port)));
                        self.send(Event::Disconnected);
                    }
                }
            }
            Command::Find { port, slave, tries } => self.find(&port, slave, &tries),
            Command::Attach(link, slave) => self.attach(link, slave),
            Command::Disconnect => self.drop_link(),
            Command::Read(addresses) => self.read(addresses),
            Command::Write(values) => self.write(&values),
            Command::Monitor(channels) => {
                self.stop_capture();
                self.channels = channels;
                self.misses = 0;
            }
            Command::Overview(channels) => {
                self.overview = channels;
                self.overview_due = Instant::now();
            }
            Command::Capture(setup) => {
                self.channels.clear();
                let Some(master) = self.master.as_mut() else {
                    return;
                };
                match fast::Capture::arm(master, &setup) {
                    Ok(c) => {
                        self.capture = Some(c);
                        self.send(Event::Fast(fast::Progress::Waiting));
                    }
                    Err(e) => self.send(Event::Error(format!("Fast capture did not start: {e}"))),
                }
            }
            Command::StopCapture => self.stop_capture(),
            Command::Watch => self.state_due = Some(Instant::now()),
            Command::Motor(on) => self.switch(|m| state::switch_motor(m, on)),
            Command::ClearAlarms => self.switch(state::clear_alarms),
        }
    }

    fn attach(&mut self, link: Box<dyn Transport>, slave: u8) {
        self.channels.clear();
        self.overview.clear();
        self.capture = None;
        self.state_due = None;
        let mut master = Master::new(link, slave, Duration::from_millis(300));
        let firmware = master.read_retry(IDENTITY, 5).ok().map(|id| id[1]);
        self.master = Some(master);
        self.send(Event::Connected { firmware });
    }

    fn find(&mut self, port: &str, slave: u8, tries: &[(u32, serialport::Parity)]) {
        self.master = None;
        for (n, (baud, parity)) in tries.iter().enumerate() {
            self.send(Event::Searching(format!(
                "Looking for the drive on {port}: {baud} baud, parity {parity} …"
            )));
            let link = match serialport::new(port, *baud)
                .parity(*parity)
                .timeout(Duration::from_millis(20))
                .open()
            {
                Ok(p) => p,
                Err(e) => {
                    self.send(Event::Error(format!("Cannot open {port}: {e}")));
                    self.send(Event::Disconnected);
                    return;
                }
            };
            let mut master = Master::new(Box::new(link), slave, Duration::from_millis(200));
            // The likeliest setting gets a second chance.
            let answered = (0..if n == 0 { 2 } else { 1 }).any(|_| {
                // A refusal is an answer too.
                matches!(master.read(IDENTITY, 5), Ok(_) | Err(Error::Exception(_)))
            });
            if answered {
                self.send(Event::Found {
                    baud: *baud,
                    parity: *parity,
                });
                self.attach(master.into_port(), slave);
                return;
            }
        }
        self.send(Event::Error(format!(
            "No drive answered on {port} at address {slave}. Check power, cable and slave address, and close JMC's program"
        )));
        self.send(Event::Disconnected);
    }

    fn capture_step(&mut self) {
        let (Some(capture), Some(master)) = (self.capture.as_mut(), self.master.as_mut()) else {
            return;
        };
        match capture.step(master) {
            Ok(progress) => {
                if matches!(progress, fast::Progress::Done(_)) {
                    self.capture = None;
                }
                self.send(Event::Fast(progress));
            }
            Err(e) => {
                self.stop_capture();
                self.send(Event::Error(format!("Fast capture stopped: {e}")));
            }
        }
    }

    fn stop_capture(&mut self) {
        if self.capture.take().is_some()
            && let Some(master) = self.master.as_mut()
        {
            // If this fails the drive only keeps waiting for its trigger.
            let _ = master.write(fast::RUN, fast::STOP);
        }
    }

    fn drop_link(&mut self) {
        self.stop_capture();
        self.master = None;
        self.channels.clear();
        self.overview.clear();
        self.send(Event::Disconnected);
    }

    fn read(&mut self, addresses: Vec<u16>) {
        let total = addresses.len();
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let mut todo = blocks(addresses.into_iter().map(|a| (a, 1)).collect(), 0, BLOCK);
        todo.reverse();
        let mut failed = Vec::new();
        let mut done = 0;
        let mut answered = false;
        while let Some((start, count)) = todo.pop() {
            let event = match master.read_retry(start, count) {
                Ok(words) => {
                    answered = true;
                    Event::Values((start..).zip(words).collect())
                }
                Err(Error::Exception(_)) if count > 1 => {
                    answered = true;
                    let half = count / 2;
                    todo.push((start + half, count - half));
                    todo.push((start, half));
                    continue;
                }
                Err(e @ Error::Exception(_)) => {
                    failed.push((start, e.to_string()));
                    Event::Progress(done, total)
                }
                // Without any answer the rest would only time out as well.
                Err(e) => {
                    let hint = if answered {
                        ""
                    } else {
                        ". Check cable, port, parity and slave address"
                    };
                    let text = format!("Reading stopped at register 0x{start:04X}: {e}{hint}");
                    let _ = self.tx.send(Event::Error(text));
                    failed.push((start, e.to_string()));
                    break;
                }
            };
            done += usize::from(count);
            let _ = self.tx.send(event);
            let _ = self.tx.send(Event::Progress(done, total));
            (self.notify)();
        }
        self.send(Event::ReadDone { failed });
    }

    /// Writes one by one with read-back and stops at the first problem.
    fn write(&mut self, values: &[(u16, u16)]) {
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let mut error = None;
        for &(address, value) in values {
            let written = master.write(address, value);
            // Read back even after an error: the drive may have taken the value.
            let now = master.read_retry(address, 1).map(|w| w[0]);
            if let Ok(v) = now {
                let _ = self.tx.send(Event::Values(vec![(address, v)]));
            }
            error = match (written, now) {
                (Err(e), Ok(v)) => Some(format!("register 0x{address:04X}: {e}. It now holds {v}")),
                (Err(e), Err(_)) => Some(format!(
                    "register 0x{address:04X}: {e}. Its value is unknown"
                )),
                (Ok(()), Err(e)) => Some(format!(
                    "register 0x{address:04X}: written, but reading it back failed: {e}"
                )),
                (Ok(()), Ok(v)) if v != value => Some(format!(
                    "register 0x{address:04X}: drive kept {v} instead of {value}"
                )),
                _ => None,
            };
            if error.is_some() {
                break;
            }
            let _ = self.tx.send(Event::Written(address, value));
            (self.notify)();
        }
        self.send(Event::WriteDone { error });
    }

    fn read_overview(&mut self) {
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let spans = self.overview.iter().map(|c| (c.address, c.words()));
        let mut words = std::collections::HashMap::new();
        for (start, count) in blocks(spans.collect(), GAP, 64) {
            if let Ok(v) = master.read(start, count) {
                words.extend((start..).zip(v));
            }
        }
        let values: Vec<_> = self
            .overview
            .iter()
            .filter_map(|c| {
                let w: Option<Vec<u16>> = (0..c.words())
                    .map(|i| words.get(&(c.address + i)).copied())
                    .collect();
                Some((c.address, c.decode(&w?)))
            })
            .collect();
        // Rarer while measuring, because every read delays the next sample.
        let pause = if self.channels.is_empty() && !values.is_empty() {
            200
        } else {
            1000
        };
        self.overview_due = Instant::now() + Duration::from_millis(pause);
        self.send(Event::Overview(values));
    }

    fn poll(&mut self) {
        let Some(master) = self.master.as_mut() else {
            return;
        };
        let spans = self
            .channels
            .iter()
            .map(|c| (c.address, c.words()))
            .collect();
        let t0 = self.start.elapsed();
        let mut words = std::collections::HashMap::new();
        for (start, count) in blocks(spans, GAP, 64) {
            match master.read(start, count) {
                Ok(v) => words.extend((start..).zip(v)),
                Err(e) => {
                    self.misses += 1;
                    let fatal =
                        !matches!(e, Error::Timeout | Error::BadReply(_)) || self.misses >= 5;
                    if fatal {
                        self.channels.clear();
                        self.send(Event::Error(format!("Live values stopped: {e}")));
                    }
                    return;
                }
            }
        }
        self.misses = 0;
        let t = (t0 + self.start.elapsed()).as_secs_f64() / 2.0;
        let values = self
            .channels
            .iter()
            .map(|c| {
                let w: Vec<u16> = (0..c.words()).map(|i| words[&(c.address + i)]).collect();
                c.decode(&w)
            })
            .collect();
        self.send(Event::Sample(Sample { t, values }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimDrive;

    fn until(w: &Worker, stop: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let e = w
                .events
                .recv_timeout(Duration::from_secs(3))
                .expect("event");
            let end = stop(&e);
            seen.push(e);
            if end {
                return seen;
            }
        }
    }

    fn connect(sim: SimDrive) -> Worker {
        let w = Worker::spawn(|| {});
        w.commands.send(Command::Attach(Box::new(sim), 1)).unwrap();
        w
    }

    fn values(events: &[Event]) -> Vec<(u16, u16)> {
        events
            .iter()
            .filter_map(|e| {
                if let Event::Values(v) = e {
                    Some(v.clone())
                } else {
                    None
                }
            })
            .flatten()
            .collect()
    }

    #[test]
    fn grouping() {
        let one = |v: &[u16]| v.iter().map(|a| (*a, 1)).collect::<Vec<_>>();
        assert_eq!(blocks(one(&[3, 1, 2, 9]), 0, 16), [(1, 3), (9, 1)]);
        assert_eq!(blocks(one(&[0, 1, 2, 3]), 0, 2), [(0, 2), (2, 2)]);
        assert_eq!(blocks(vec![(0x834, 2), (0x838, 2)], 6, 64), [(0x834, 6)]);
        assert_eq!(blocks(vec![(0xFFFF, 1)], 6, 64), [(0xFFFF, 1)]);
    }

    #[test]
    fn splits_refused_reads_and_reports_missing_registers() {
        let mut sim = SimDrive::new((0..40).filter(|a| *a != 7).map(|a| (a, a * 2)));
        sim.max_read = 5;
        let w = connect(sim);
        w.commands.send(Command::Read((0..40).collect())).unwrap();
        let events = until(&w, |e| matches!(e, Event::ReadDone { .. }));
        let mut got = values(&events);
        got.sort_unstable();
        assert_eq!(
            got,
            (0..40)
                .filter(|a| *a != 7)
                .map(|a| (a, a * 2))
                .collect::<Vec<_>>()
        );
        let Some(Event::ReadDone { failed }) = events.last() else {
            panic!()
        };
        assert_eq!(failed.iter().map(|f| f.0).collect::<Vec<_>>(), [7]);
    }

    #[test]
    fn write_stops_when_the_drive_keeps_its_value() {
        let mut sim = SimDrive::new([(1, 10), (2, 20), (3, 30)]);
        sim.stuck = vec![2];
        let w = connect(sim);
        w.commands
            .send(Command::Write(vec![(1, 11), (2, 21), (3, 31)]))
            .unwrap();
        let events = until(&w, |e| matches!(e, Event::WriteDone { .. }));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Written(..)))
                .count(),
            1
        );
        let Some(Event::WriteDone { error: Some(text) }) = events.last() else {
            panic!()
        };
        assert!(text.contains("kept 20 instead of 21"), "{text}");
        w.commands.send(Command::Read(vec![1, 2, 3])).unwrap();
        assert_eq!(
            values(&until(&w, |e| matches!(e, Event::ReadDone { .. }))),
            [(1, 11), (2, 20), (3, 30)]
        );
    }

    // Windows has no fake serial ports, and those of macOS refuse baud rates.
    #[cfg(target_os = "linux")]
    #[test]
    fn finds_the_line_settings() {
        use serialport::{Parity, SerialPort};
        use std::io::{Read, Write};
        let (mut far, near) = serialport::TTYPort::pair().unwrap();
        let port = near.name().unwrap();
        far.set_timeout(Duration::from_secs(5)).unwrap();
        std::thread::spawn(move || {
            let mut sim = SimDrive::new([]);
            let mut frame = [0; 8];
            // Deaf for the two tries of the first setting and one of the second.
            for n in 0.. {
                if far.read_exact(&mut frame).is_err() {
                    return;
                }
                if n < 3 {
                    continue;
                }
                sim.write_all(&frame).unwrap();
                let mut reply = Vec::new();
                sim.read_to_end(&mut reply).unwrap();
                far.write_all(&reply).unwrap();
            }
        });
        let w = Worker::spawn(|| {});
        let find = |tries| Command::Find {
            port: port.clone(),
            slave: 1,
            tries,
        };
        w.commands
            .send(find(vec![
                (57600, Parity::None),
                (9600, Parity::None),
                (115_200, Parity::None),
            ]))
            .unwrap();
        let events = until(&w, |e| {
            matches!(e, Event::Connected { .. } | Event::Disconnected)
        });
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Found { baud: 115_200, .. })),
            "{events:?}"
        );
        assert!(
            matches!(
                events.last(),
                Some(Event::Connected {
                    firmware: Some(604)
                })
            ),
            "{events:?}"
        );
        drop(near);
    }

    // Windows has no fake serial ports, and those of macOS refuse baud rates.
    #[cfg(target_os = "linux")]
    #[test]
    fn works_over_a_real_serial_device() {
        use serialport::SerialPort;
        use std::io::{Read, Write};
        let (mut far, near) = serialport::TTYPort::pair().unwrap();
        let name = near.name().unwrap();
        far.set_timeout(Duration::from_millis(100)).unwrap();
        std::thread::spawn(move || {
            let mut sim = SimDrive::new([(5, 1234)]);
            let mut frame = [0; 8];
            while far.read_exact(&mut frame).is_ok() {
                sim.write_all(&frame).unwrap();
                let mut reply = Vec::new();
                sim.read_to_end(&mut reply).unwrap();
                far.write_all(&reply).unwrap();
            }
        });
        let w = Worker::spawn(|| {});
        let cfg = SerialConfig {
            port: name,
            baud: 57600,
            parity: serialport::Parity::None,
            slave: 1,
        };
        w.commands.send(Command::Connect(cfg)).unwrap();
        w.commands.send(Command::Read(vec![5])).unwrap();
        let events = until(&w, |e| matches!(e, Event::ReadDone { .. }));
        assert_eq!(values(&events), [(5, 1234)], "{events:?}");
        drop(near);
    }
}
