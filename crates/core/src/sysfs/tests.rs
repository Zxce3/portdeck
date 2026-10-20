use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;

fn put(root: &Path, rel: &str, value: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, value).unwrap();
}

fn link(root: &Path, from: &str, to: &str) {
    let p = root.join(from);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    symlink(root.join(to), p).unwrap();
}

/// One controller, a USB 2 and a USB 3 root hub, and a USB stick holding `/`.
fn fake_tree() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    let pci = "sys/devices/pci0000:00/0000:00:14.0";
    for (bus, speed) in [(1, "480"), (2, "10000")] {
        let hub = format!("{pci}/usb{bus}");
        put(r, &format!("{hub}/maxchild"), "2");
        put(r, &format!("{hub}/speed"), speed);
        link(r, &format!("sys/bus/usb/devices/usb{bus}"), &hub);
        for n in 1..=2 {
            let port = format!("{hub}/{bus}-0:1.0/usb{bus}-port{n}");
            put(r, &format!("{port}/disable"), "0");
            put(r, &format!("{port}/connect_type"), "hotplug");
        }
    }
    link(
        r,
        &format!("{pci}/usb1/1-0:1.0/usb1-port1/peer"),
        &format!("{pci}/usb2/2-0:1.0/usb2-port1"),
    );
    link(
        r,
        &format!("{pci}/usb2/2-0:1.0/usb2-port1/peer"),
        &format!("{pci}/usb1/1-0:1.0/usb1-port1"),
    );
    let dev = format!("{pci}/usb1/1-1");
    for (f, v) in [
        ("idVendor", "0781"),
        ("idProduct", "5567"),
        ("product", "Stick"),
        ("authorized", "1"),
        ("bMaxPower", "200mA"),
        ("bDeviceClass", "00"),
        ("power/control", "on"),
    ] {
        put(r, &format!("{dev}/{f}"), v);
    }
    put(r, &format!("{dev}/1-1:1.0/bInterfaceClass"), "08");
    link(r, "sys/bus/usb/devices/1-1", &dev);
    link(r, &format!("{pci}/usb1/1-0:1.0/usb1-port1/device"), &dev);

    let blk = format!("{dev}/1-1:1.0/host0/block/sda/sda1");
    put(r, &format!("{blk}/dev"), "8:1");
    link(r, "sys/class/block/sda1", &blk);
    put(r, "proc/1/mountinfo", "30 1 8:1 / / rw - ext4 /dev/sda1 rw\n");

    let input = "sys/devices/platform/i8042/serio0/input/input3";
    put(r, &format!("{input}/name"), "AT keyboard");
    put(r, &format!("{input}/capabilities/key"), "fffffffffffffffe");
    link(r, "sys/class/input/input3", input);
    t
}

#[test]
fn scans_and_merges_peer_ports() {
    let t = fake_tree();
    let hw = SysfsBackend::with_root(t.path()).scan().unwrap();
    // Two sockets: port 1 (merged halves), port 2 on each side (unpeered).
    assert_eq!(hw.ports.len(), 3);
    let p = &hw.ports[0];
    assert_eq!(p.id, "0000:00:14.0/hs/1");
    assert_eq!(p.halves.len(), 2);
    let d = p.device.as_ref().unwrap();
    assert_eq!((d.sys.as_str(), d.max_power_ma, d.class.as_str()), ("1-1", 200, "Mass storage"));
    assert_eq!(d.block_devices[0].mounts, ["/"]);
    assert_eq!(hw.system_disks, ["1-1"]);
    assert!(hw.inputs[0].keyboard && hw.inputs[0].builtin);
}

#[test]
fn writes_only_known_attributes() {
    let t = fake_tree();
    let mut b = SysfsBackend::with_root(t.path());
    b.apply(&Op::PortDisable { port: "usb1-port1".into(), disable: true }).unwrap();
    assert!(b.scan().unwrap().ports[0].disabled);

    for bad in ["../../etc", "usb1-port1/../x", "usb1-port", ""] {
        assert!(b.apply(&Op::PortDisable { port: bad.into(), disable: true }).is_err(), "{bad}");
    }
    for bad in ["..", "1-1/../..", "usb1/x", "1-1:1.0"] {
        assert!(b.apply(&Op::Authorize { device: bad.into(), authorize: false }).is_err(), "{bad}");
    }
    let unbind = Op::Unbind { interface: "1-1:1.0".into(), driver: "../x".into() };
    assert!(b.apply(&unbind).is_err());
    // Missing attributes are never created.
    assert!(b.apply(&Op::Remove { device: "1-1".into() }).is_err());
    assert!(!t.path().join("sys/bus/usb/devices/1-1/remove").exists());
}

#[test]
fn capability_bitmaps() {
    assert!(has_bit("1 0", usize::BITS as usize));
    assert!(has_bit("3", 0) && has_bit("3", 1) && !has_bit("3", 2));
    assert!(!has_bit("", 0));
}
