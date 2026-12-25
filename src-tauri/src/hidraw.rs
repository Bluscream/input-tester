//! USB ids of an `OpenRGB` device on Linux, where its location is a hidraw node
//! (`HID: /dev/hidraw1`) rather than a path with `VID_`/`PID_` in it.
//!
//! The node's sysfs `uevent` names the device: `HID_ID=0003:0000320F:0000505B` (bus, vendor,
//! product). The ids are what the input device list matches names by.

use std::path::Path;

/// `/dev/hidraw1` from an `OpenRGB` location like `HID: /dev/hidraw1`.
fn hidraw_node(location: &str) -> Option<&str> {
    let node = location.trim().strip_prefix("HID:")?.trim();
    let name = node.strip_prefix("/dev/")?;
    (name.starts_with("hidraw") && name.len() > "hidraw".len() && !name.contains('/'))
        .then_some(name)
}

/// Vendor and product from a hidraw `uevent`'s `HID_ID=bus:vendor:product` line.
fn ids_from_uevent(uevent: &str) -> Option<(u16, u16)> {
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = id.trim().split(':');
    let (_bus, vendor, product) = (parts.next()?, parts.next()?, parts.next()?);
    let hex = |s: &str| {
        u32::from_str_radix(s, 16)
            .ok()
            .and_then(|v| u16::try_from(v).ok())
    };
    Some((hex(vendor)?, hex(product)?))
}

/// USB vendor and product of the hidraw node in an `OpenRGB` location, read from sysfs.
pub fn usb_ids(location: &str) -> Option<(u16, u16)> {
    let name = hidraw_node(location)?;
    let uevent = Path::new("/sys/class/hidraw")
        .join(name)
        .join("device/uevent");
    ids_from_uevent(&std::fs::read_to_string(uevent).ok()?)
}

/// Whether `host` is this machine, so a hidraw node `OpenRGB` reports is one of ours.
pub fn is_local_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidraw_nodes_from_locations() {
        assert_eq!(hidraw_node("HID: /dev/hidraw1"), Some("hidraw1"));
        assert_eq!(hidraw_node("HID:/dev/hidraw12"), Some("hidraw12"));
        assert_eq!(hidraw_node("HID: /dev/hidraw"), None);
        assert_eq!(hidraw_node("HID: /dev/../etc/hidraw1"), None);
        assert_eq!(hidraw_node(r"\\?\HID#VID_046D&PID_C084"), None);
        assert_eq!(hidraw_node("I2C: /dev/i2c-3, address 0x40"), None);
    }

    #[test]
    fn ids_from_a_real_uevent() {
        let uevent = "DRIVER=hid-generic\nHID_ID=0003:0000320F:0000505B\n\
                      HID_NAME=Evision RGB Keyboard\nHID_PHYS=usb-0000:00:14.0-2/input1\n";
        assert_eq!(ids_from_uevent(uevent), Some((0x320F, 0x505B)));
        assert_eq!(ids_from_uevent("DRIVER=x\n"), None);
        assert_eq!(
            ids_from_uevent("HID_ID=0003:FFFFFFFF:0001\n"),
            None,
            "out of range"
        );
    }

    #[test]
    fn local_hosts() {
        for host in ["127.0.0.1", "localhost", "::1", "[::1]", "127.1.2.3"] {
            assert!(is_local_host(host), "{host}");
        }
        for host in ["192.168.2.11", "nas", "example.com"] {
            assert!(!is_local_host(host), "{host}");
        }
    }
}
