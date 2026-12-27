// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Reads from a real drive and makes one fast capture. Writes nothing but the
//! scope setup. Runs only with the port given:
//! `JMC_PORT=/dev/ttyUSB0 cargo test --test real_drive -- --nocapture`

use ihsv_drive_tool::fast::{self, Progress, Setup};
use ihsv_drive_tool::model::{ParamFile, list_drive_types};
use ihsv_drive_tool::worker::{Command, Event, Worker};
use serialport::Parity;
use std::path::Path;
use std::time::{Duration, Instant};

#[test]
fn reads_and_captures() {
    let Ok(port) = std::env::var("JMC_PORT") else {
        return;
    };
    let w = Worker::spawn(|| {});
    let until = |what: &str, stop: &mut dyn FnMut(Event) -> bool| {
        let start = Instant::now();
        while !stop(
            w.events
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("nothing more while: {what}")),
        ) {
            assert!(start.elapsed() < Duration::from_secs(60), "{what} too long");
        }
        println!("{what}: {:.2} s", start.elapsed().as_secs_f64());
    };
    // The wrong setting first, to exercise the search.
    let tries = vec![(9600, Parity::Even), (57600, Parity::Even)];
    w.commands
        .send(Command::Find {
            port,
            slave: 1,
            tries,
        })
        .unwrap();
    until("connect", &mut |e| match e {
        Event::Connected { firmware } => {
            println!("firmware {firmware:?}");
            true
        }
        Event::Error(e) => panic!("{e}"),
        _ => false,
    });

    let dir = ihsv_drive_tool::download::available();
    let types = list_drive_types(&dir.expect("JMC files"));
    let v6 = types.iter().find(|t| t.label == "513 V6").unwrap();
    let file = ParamFile::load_template(&v6.params).unwrap();
    let mut read = std::collections::HashMap::new();
    let addresses = file.params.iter().map(|p| p.address).collect();
    w.commands.send(Command::Read(addresses)).unwrap();
    until("read all parameters", &mut |e| match e {
        Event::Values(v) => {
            read.extend(v);
            false
        }
        Event::ReadDone { failed } => {
            println!("{} values, refused: {failed:?}", read.len());
            true
        }
        Event::Error(e) => panic!("{e}"),
        _ => false,
    });
    // The rule behind `unused`: such registers return their own number.
    let own = |p: &&ihsv_drive_tool::model::Param| read.get(&p.address) == Some(&p.address);
    let (unused, used): (Vec<_>, Vec<_>) = file.params.iter().partition(|p| p.unused);
    let codes = |v: Vec<&ihsv_drive_tool::model::Param>| {
        v.iter()
            .map(|p| format!("{}={}", p.code, read[&p.address]))
            .collect::<Vec<_>>()
    };
    println!(
        "{} unused, with another value: {:?}",
        unused.len(),
        codes(unused.iter().copied().filter(|p| !own(p)).collect())
    );
    println!(
        "{} used, returning their number: {:?}",
        used.len(),
        codes(used.iter().copied().filter(own).collect())
    );
    if let Ok(path) = std::env::var("JMC_COMPARE") {
        let export = ParamFile::load(Path::new(&path)).unwrap();
        for p in export.params.iter().filter(|p| !p.unused) {
            let (Some(now), Some(then)) = (read.get(&p.address), p.file_value) else {
                continue;
            };
            let now = p.decode(*now);
            if now != then {
                println!(
                    "  {} {}: file {}, drive {}",
                    p.code,
                    p.name,
                    p.format(then),
                    p.format(now)
                );
            }
        }
    }

    // Current noise at standstill crosses its own mean.
    let setup = Setup {
        signals: [2, 1, 35, 8],
        trigger_slot: 3,
        level: -22,
        rising: true,
        step: 1,
    };
    w.commands.send(Command::Capture(setup)).unwrap();
    until("fast capture", &mut |e| match e {
        Event::Fast(Progress::Done(rows)) => {
            assert_eq!(rows.len(), fast::SAMPLES);
            println!("around the trigger: {:?}", &rows[198..203]);
            true
        }
        Event::Error(e) => panic!("{e}"),
        _ => false,
    });
}

/// Several captures in a row, among them a slow one. Triggers on current noise,
/// so nothing has to move.
#[test]
fn captures_again_and_again() {
    let Ok(port) = std::env::var("JMC_PORT") else {
        return;
    };
    let w = Worker::spawn(|| {});
    let next = || match w.events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Error(e)) => panic!("{e}"),
        Ok(e) => e,
        Err(_) => panic!("the drive code went silent"),
    };
    w.commands
        .send(Command::Find {
            port,
            slave: 1,
            tries: vec![(57600, Parity::Even)],
        })
        .unwrap();
    while !matches!(next(), Event::Connected { .. }) {}
    for step in [1, 1, 1, 500, 1] {
        // Present torque in steps of 0.1 %, inside the noise. It drifts, so it
        // is read again every time.
        w.commands.send(Command::Read(vec![0x0844])).unwrap();
        let mut level = 0;
        loop {
            match next() {
                Event::Values(v) => level = i32::from(v[0].1 as i16),
                Event::ReadDone { .. } => break,
                _ => {}
            }
        }
        let start = Instant::now();
        let setup = Setup {
            signals: [2, 4, 5, 8],
            trigger_slot: 3,
            level,
            rising: true,
            step,
        };
        w.commands.send(Command::Capture(setup)).unwrap();
        let mut ready = None;
        let rows = loop {
            match next() {
                Event::Fast(Progress::Reading(_)) => {
                    ready.get_or_insert(start.elapsed().as_secs_f64());
                }
                Event::Fast(Progress::Done(rows)) => break rows,
                _ => {}
            }
            let limit = 20.0 + 4000.0 * fast::sample_time(step);
            assert!(start.elapsed().as_secs_f64() < limit, "step {step}: stuck");
        };
        println!(
            "{:6.0} Hz: ready after {:.2} s, read after {:.2} s, current around trigger {:?}",
            1.0 / fast::sample_time(step),
            ready.unwrap(),
            start.elapsed().as_secs_f64(),
            rows[197..203].iter().map(|r| r[3]).collect::<Vec<_>>()
        );
        assert_eq!(rows.len(), fast::SAMPLES);
    }
}
