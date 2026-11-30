//! In-memory hardware for tests and `portdeck-daemon --mock`.

use std::sync::{Arc, Mutex};

use crate::backend::{Backend, Op};
use crate::model::*;

#[derive(Default)]
pub struct MockState {
    pub hw: Hardware,
    pub ops: Vec<Op>,
    /// Devices hidden by a disabled port or a remove, with their inputs.
    unplugged: Vec<(String, Device, Vec<Input>)>,
    /// Make the next matching write fail.
    pub fail: Option<Op>,
}

/// Cloning shares the state, so a test can inspect what the engine did.
#[derive(Clone, Default)]
pub struct MockBackend(pub Arc<Mutex<MockState>>);

fn each_port(ports: &mut [Port], f: &mut dyn FnMut(&mut Port)) {
    for p in ports {
        f(p);
        if let Some(d) = &mut p.device {
            each_port(&mut d.ports, f);
        }
    }
}

impl MockState {
    fn with_device(&mut self, sys: &str, f: impl Fn(&mut Device)) -> Result<(), String> {
        let mut found = false;
        each_port(&mut self.hw.ports, &mut |p| {
            if let Some(d) = p.device.as_mut().filter(|d| d.sys == sys) {
                f(d);
                found = true;
            }
        });
        found.then_some(()).ok_or_else(|| format!("no such device {sys}"))
    }

    pub fn unplug(&mut self, port_id: &str) {
        let mut taken = None;
        each_port(&mut self.hw.ports, &mut |p| {
            if p.id == port_id {
                taken = p.device.take();
            }
        });
        if let Some(d) = taken {
            let sys: Vec<String> = d.subtree().iter().map(|d| d.sys.clone()).collect();
            let (gone, kept) = std::mem::take(&mut self.hw.inputs)
                .into_iter()
                .partition(|i| i.usb.as_ref().is_some_and(|u| sys.contains(u)));
            self.hw.inputs = kept;
            self.unplugged.push((port_id.to_string(), d, gone));
        }
    }

    pub fn replug(&mut self, port_id: &str) {
        if let Some(i) = self.unplugged.iter().position(|(p, ..)| p == port_id) {
            let (_, mut d, inputs) = self.unplugged.remove(i);
            // The kernel hands out a fresh, authorized device.
            d.authorized = true;
            self.hw.inputs.extend(inputs);
            each_port(&mut self.hw.ports, &mut |p| {
                if p.id == port_id {
                    p.device = Some(d.clone());
                }
            });
        }
    }

    fn apply(&mut self, op: &Op) -> Result<(), String> {
        if self.fail.as_ref() == Some(op) {
            return Err("mock failure".into());
        }
        match op {
            Op::PortDisable { port, disable } => {
                let mut id = None;
                each_port(&mut self.hw.ports, &mut |p| {
                    if let Some(h) = p.halves.iter_mut().find(|h| h.name == *port) {
                        h.disabled = *disable;
                        p.disabled = p.halves.iter().any(|h| h.disabled);
                        id = Some((p.id.clone(), p.disabled));
                    }
                });
                match id.ok_or("no such port")? {
                    (id, true) => self.unplug(&id),
                    (id, false) => self.replug(&id),
                }
            }
            Op::Authorize { device, authorize } => {
                self.with_device(device, |d| d.authorized = *authorize)?
            }
            Op::Autosuspend { device, auto } => self.with_device(device, |d| {
                d.autosuspend = if *auto { "auto" } else { "on" }.into()
            })?,
            Op::Unbind { interface, .. } | Op::Probe { interface } => {
                let bind = matches!(op, Op::Probe { .. });
                let sys = interface.split(':').next().unwrap_or_default().to_string();
                self.with_device(&sys, |d| {
                    for i in d.interfaces.iter_mut().filter(|i| i.sys == *interface) {
                        i.driver = bind.then(|| "mock".to_string());
                    }
                })?
            }
            Op::Reset { .. } => {}
            Op::Unmount { mountpoint } => each_port(&mut self.hw.ports, &mut |p| {
                if let Some(d) = &mut p.device {
                    for b in &mut d.block_devices {
                        b.mounts.retain(|m| m != mountpoint);
                    }
                }
            }),
            Op::Remove { device } => {
                let id = self
                    .hw
                    .all_ports()
                    .iter()
                    .find(|p| p.device.as_ref().is_some_and(|d| d.sys == *device))
                    .map(|p| p.id.clone())
                    .ok_or("no such device")?;
                self.unplug(&id);
            }
        }
        Ok(())
    }
}

impl Backend for MockBackend {
    fn scan(&mut self) -> Result<Hardware, String> {
        Ok(self.0.lock().unwrap().hw.clone())
    }

    fn apply(&mut self, op: &Op) -> Result<(), String> {
        let mut s = self.0.lock().unwrap();
        s.apply(op)?;
        s.ops.push(op.clone());
        Ok(())
    }
}

/// A machine with a keyboard, mouse, stick, phone, webcam and one empty socket.
pub fn demo() -> MockBackend {
    let port = |n: u32, connect_type, device: Option<Device>| Port {
        id: format!("mock/hs/{n}"),
        halves: vec![Half { name: format!("usb1-port{n}"), disabled: false }],
        connect_type,
        can_disable: true,
        device,
        ..Port::default()
    };
    let device = |n: u32, vid: &str, pid: &str, product: &str, class: (u8, u8, u8)| Device {
        sys: format!("1-{n}"),
        vendor_id: vid.into(),
        product_id: pid.into(),
        product: product.into(),
        serial: format!("SN{n}"),
        class: match class.0 {
            3 => "Human interface",
            8 => "Mass storage",
            14 => "Video",
            _ => "Miscellaneous",
        }
        .into(),
        speed_mbps: "480".into(),
        max_power_ma: 100,
        bus: 1,
        devnum: n + 1,
        authorized: true,
        autosuspend: "on".into(),
        interfaces: vec![Interface {
            sys: format!("1-{n}:1.0"),
            class: class.0,
            subclass: class.1,
            protocol: class.2,
            driver: Some("mock".into()),
        }],
        ..Device::default()
    };
    let mut stick = device(3, "0781", "5567", "Flash drive", (8, 6, 80));
    stick.block_devices =
        vec![BlockDevice { name: "sda1".into(), mounts: vec!["/media/stick".into()], held: false }];
    let mut phone = device(4, "2717", "ff88", "Phone tether", (0xef, 4, 1));
    phone.net_interfaces = vec!["usb0".into()];
    let ports = vec![
        port(1, ConnectType::Hotplug, Some(device(1, "046d", "c31c", "Keyboard", (3, 1, 1)))),
        port(2, ConnectType::Hotplug, Some(device(2, "046d", "c077", "Mouse", (3, 1, 2)))),
        port(3, ConnectType::Hotplug, Some(stick)),
        port(4, ConnectType::Hotplug, Some(phone)),
        port(5, ConnectType::Hotplug, None),
        port(6, ConnectType::Hardwired, Some(device(6, "2b7e", "b868", "Webcam", (14, 1, 0)))),
    ];
    let input = |name: &str, keyboard, pointer, usb: Option<&str>| Input {
        name: name.into(),
        keyboard,
        pointer,
        usb: usb.map(String::from),
        builtin: usb.is_none(),
    };
    let hw = Hardware {
        ports,
        inputs: vec![
            input("Internal keyboard", true, false, None),
            input("Touchpad", false, true, None),
            input("USB keyboard", true, false, Some("1-1")),
            input("USB mouse", false, true, Some("1-2")),
        ],
        system_disks: vec![],
        default_route: Some("1-4".into()),
    };
    MockBackend(Arc::new(Mutex::new(MockState { hw, ..MockState::default() })))
}
