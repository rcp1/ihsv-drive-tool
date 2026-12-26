// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Modbus RTU master: functions 3 (read), 6 (write one) and 16 (write several).

use std::fmt;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

pub trait Transport: Read + Write + Send {
    fn discard_input(&mut self) -> io::Result<()>;
}

impl Transport for Box<dyn serialport::SerialPort> {
    fn discard_input(&mut self) -> io::Result<()> {
        self.clear(serialport::ClearBuffer::Input)
            .map_err(io::Error::from)
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Timeout,
    BadReply(&'static str),
    /// The drive refused the request.
    Exception(u8),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "serial port error: {e}"),
            Self::Timeout => write!(f, "no answer from drive"),
            Self::BadReply(what) => write!(f, "damaged answer from drive ({what})"),
            Self::Exception(1) => write!(f, "drive refused: function not supported"),
            Self::Exception(2) => write!(f, "drive refused: unknown register"),
            Self::Exception(3) => write!(f, "drive refused: value not allowed"),
            Self::Exception(c) => write!(f, "drive refused with code {c}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |crc, b| {
        (0..8).fold(crc ^ u16::from(*b), |c, _| {
            if c & 1 == 1 {
                (c >> 1) ^ 0xA001
            } else {
                c >> 1
            }
        })
    })
}

pub fn with_crc(mut frame: Vec<u8>) -> Vec<u8> {
    let crc = crc16(&frame);
    frame.extend(crc.to_le_bytes());
    frame
}

pub struct Master {
    port: Box<dyn Transport>,
    slave: u8,
    timeout: Duration,
}

impl Master {
    pub fn new(port: Box<dyn Transport>, slave: u8, timeout: Duration) -> Self {
        Self {
            port,
            slave,
            timeout,
        }
    }

    pub fn into_port(self) -> Box<dyn Transport> {
        self.port
    }

    fn fill(&mut self, buf: &mut [u8], deadline: Instant) -> Result<(), Error> {
        let mut n = 0;
        while n < buf.len() {
            match self.port.read(&mut buf[n..]) {
                Ok(0) => {}
                Ok(k) => {
                    n += k;
                    continue;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e.into()),
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
        }
        Ok(())
    }

    /// Sends a request and returns the checked answer without its CRC.
    fn transact(&mut self, function: u8, body: &[u8], expected: usize) -> Result<Vec<u8>, Error> {
        let mut request = vec![self.slave, function];
        request.extend(body);
        self.port.discard_input()?;
        self.port.write_all(&with_crc(request))?;
        self.port.flush()?;
        let deadline = Instant::now() + self.timeout;
        let mut reply = vec![0; 5];
        self.fill(&mut reply, deadline)?;
        if reply[1] != function | 0x80 {
            reply.resize(expected, 0);
            self.fill(&mut reply[5..], deadline)?;
        }
        let (data, crc) = reply.split_at(reply.len() - 2);
        if crc16(data).to_le_bytes() != crc {
            return Err(Error::BadReply("checksum"));
        }
        if data[0] != self.slave {
            return Err(Error::BadReply("wrong address"));
        }
        if data[1] == function | 0x80 {
            return Err(Error::Exception(data[2]));
        }
        if data[1] != function {
            return Err(Error::BadReply("wrong function"));
        }
        Ok(data.to_vec())
    }

    pub fn read(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error> {
        assert!((1..=125).contains(&count));
        let [ah, al] = address.to_be_bytes();
        let [ch, cl] = count.to_be_bytes();
        let bytes = usize::from(count) * 2;
        let reply = self.transact(3, &[ah, al, ch, cl], bytes + 5)?;
        if usize::from(reply[2]) != bytes {
            return Err(Error::BadReply("length"));
        }
        Ok(reply[3..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|w| u16::from_be_bytes(*w))
            .collect())
    }

    /// Reading is safe to repeat, so short glitches are retried.
    pub fn read_retry(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error> {
        for _ in 0..2 {
            match self.read(address, count) {
                Err(Error::Timeout | Error::BadReply(_)) => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                other => return other,
            }
        }
        self.read(address, count)
    }

    /// Function 16, several registers at once. Only the scope setup needs it.
    pub fn write_many(&mut self, address: u16, values: &[u16]) -> Result<(), Error> {
        assert!((1..=60).contains(&values.len()));
        let mut body = address.to_be_bytes().to_vec();
        body.extend((values.len() as u16).to_be_bytes());
        let head = body.clone();
        body.push((values.len() * 2) as u8);
        body.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        let reply = self.transact(16, &body, 8)?;
        if reply[2..] != head {
            return Err(Error::BadReply("echo"));
        }
        Ok(())
    }

    /// Writes once. A failed write is never repeated automatically.
    pub fn write(&mut self, address: u16, value: u16) -> Result<(), Error> {
        let [ah, al] = address.to_be_bytes();
        let [vh, vl] = value.to_be_bytes();
        let reply = self.transact(6, &[ah, al, vh, vl], 8)?;
        if reply[2..] != [ah, al, vh, vl] {
            return Err(Error::BadReply("echo"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Canned(VecDeque<u8>);
    impl Read for Canned {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Canned {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Transport for Canned {
        fn discard_input(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn master(reply: Vec<u8>) -> Master {
        Master::new(Box::new(Canned(reply.into())), 1, Duration::from_millis(5))
    }

    #[test]
    fn crc_reference_value() {
        assert_eq!(
            with_crc(vec![1, 3, 0, 0, 0, 10]),
            [1, 3, 0, 0, 0, 10, 0xC5, 0xCD]
        );
    }

    #[test]
    fn rejects_bad_answers() {
        assert_eq!(
            master(with_crc(vec![1, 3, 2, 0x12, 0x34]))
                .read(0, 1)
                .unwrap(),
            [0x1234]
        );
        assert!(matches!(master(vec![]).read(0, 1), Err(Error::Timeout)));
        assert!(matches!(
            master(vec![1, 3, 2, 0, 0, 0, 0]).read(0, 1),
            Err(Error::BadReply("checksum"))
        ));
        assert!(matches!(
            master(with_crc(vec![2, 3, 2, 0, 0])).read(0, 1),
            Err(Error::BadReply("wrong address"))
        ));
        assert!(matches!(
            master(with_crc(vec![1, 0x83, 2])).read(0, 1),
            Err(Error::Exception(2))
        ));
        assert!(matches!(
            master(with_crc(vec![1, 6, 0, 1, 0, 9])).write(1, 8),
            Err(Error::BadReply("echo"))
        ));
    }
}
