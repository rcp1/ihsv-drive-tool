// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Serial ports to offer, and which of them can be the drive's adapter.

use serialport::{SerialPortInfo, SerialPortType};

pub fn list() -> Vec<SerialPortInfo> {
    useful(serialport::available_ports().unwrap_or_default())
}

fn useful(mut ports: Vec<SerialPortInfo>) -> Vec<SerialPortInfo> {
    ports.retain(|p| {
        let name = &p.port_name;
        // Built-in ports of Linux without hardware would fill the list. macOS
        // has a debug port and lists every adapter twice, as "tty." for incoming
        // calls and as "cu.", which is the one to use.
        !name.contains("ttyS") && !name.contains("/tty.") && !name.contains("debug-console")
    });
    ports.sort_by(|a, b| a.port_name.cmp(&b.port_name));
    ports
}

/// Ports that may be the drive's: USB adapters, or without any the other ports,
/// but never Bluetooth.
pub fn candidates(ports: &[SerialPortInfo]) -> Vec<&str> {
    let named = |wanted: &dyn Fn(&SerialPortInfo) -> bool| -> Vec<&str> {
        let ports = ports.iter().filter(|p| wanted(p));
        ports.map(|p| p.port_name.as_str()).collect()
    };
    let usb = named(&|p| matches!(p.port_type, SerialPortType::UsbPort(_)));
    if !usb.is_empty() {
        return usb;
    }
    named(&|p| p.port_type != SerialPortType::BluetoothPort && !p.port_name.contains("Bluetooth"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serialport::UsbPortInfo;

    fn port(name: &str, port_type: SerialPortType) -> SerialPortInfo {
        SerialPortInfo {
            port_name: name.into(),
            port_type,
        }
    }

    fn usb(name: &str) -> SerialPortInfo {
        let info = UsbPortInfo {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: None,
            manufacturer: None,
            product: None,
        };
        port(name, SerialPortType::UsbPort(info))
    }

    fn other(name: &str) -> SerialPortInfo {
        port(name, SerialPortType::Unknown)
    }

    fn check(ports: Vec<SerialPortInfo>, listed: &[&str], chosen: &[&str]) {
        let ports = useful(ports);
        let names: Vec<_> = ports.iter().map(|p| p.port_name.as_str()).collect();
        assert_eq!(names, listed);
        assert_eq!(candidates(&ports), chosen);
    }

    #[test]
    fn macos_lists_every_adapter_twice() {
        let bluetooth = "/dev/cu.Bluetooth-Incoming-Port";
        let others = || {
            vec![
                other(bluetooth),
                other("/dev/tty.Bluetooth-Incoming-Port"),
                other("/dev/cu.debug-console"),
                other("/dev/tty.debug-console"),
            ]
        };
        check(others(), &[bluetooth], &[]);
        let mut ports = others();
        ports.extend([usb("/dev/tty.usbserial-A1"), usb("/dev/cu.usbserial-A1")]);
        let adapter = "/dev/cu.usbserial-A1";
        check(ports, &[bluetooth, adapter], &[adapter]);
    }

    #[test]
    fn usb_goes_before_built_in_ports() {
        // Windows does not tell Bluetooth ports from built-in ones.
        check(
            vec![usb("COM5"), other("COM1"), other("COM3")],
            &["COM1", "COM3", "COM5"],
            &["COM5"],
        );
        check(vec![other("COM1")], &["COM1"], &["COM1"]);
        check(
            vec![usb("COM5"), usb("COM4")],
            &["COM4", "COM5"],
            &["COM4", "COM5"],
        );
    }

    #[test]
    fn linux_ports() {
        check(
            vec![
                port("/dev/ttyS0", SerialPortType::PciPort),
                usb("/dev/ttyUSB0"),
                port("/dev/rfcomm0", SerialPortType::BluetoothPort),
            ],
            &["/dev/rfcomm0", "/dev/ttyUSB0"],
            &["/dev/ttyUSB0"],
        );
        check(Vec::new(), &[], &[]);
    }

    /// What this computer has: `cargo test --lib this_computer -- --nocapture`
    #[test]
    fn this_computer() {
        let ports = list();
        println!("{ports:?}\ncandidates: {:?}", candidates(&ports));
    }
}
