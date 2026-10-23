//! Which ports are protected, and which controls exist on this hardware.

use crate::model::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Keyboard,
    Pointer,
}

/// A mouse that also exposes keyboard keys must not count as "a keyboard left".
fn reliable(input: &Input, kind: Kind, hw: &Hardware) -> bool {
    let Some(usb) = &input.usb else { return true };
    if kind == Kind::Pointer {
        return true;
    }
    let Some(device) = find_device(hw, usb) else { return false };
    let has =
        |p: u8| device.interfaces.iter().any(|i| (i.class, i.subclass, i.protocol) == (3, 1, p));
    has(1) || !has(2)
}

fn find_device<'a>(hw: &'a Hardware, sys: &str) -> Option<&'a Device> {
    hw.all_ports().into_iter().filter_map(|p| p.device.as_ref()).find(|d| d.sys == sys)
}

/// Why this port must not be disrupted, if it must not.
pub fn lock(hw: &Hardware, port: &Port) -> Option<String> {
    let device = port.device.as_ref()?;
    let lost: Vec<&Device> = device.subtree();
    let is_lost = |sys: &str| lost.iter().any(|d| d.sys == sys);

    if lost.iter().any(|d| hw.system_disks.contains(&d.sys)) {
        return Some("holds the system disk".into());
    }
    let internal = lost.iter().any(|d| {
        let hardwired = hw.all_ports().iter().any(|p| {
            p.connect_type == ConnectType::Hardwired
                && p.device.as_ref().is_some_and(|x| x.sys == d.sys)
        });
        hardwired && hw.inputs.iter().any(|i| i.usb.as_deref() == Some(d.sys.as_str()))
    });
    if internal {
        return Some("internal keyboard or touchpad".into());
    }
    for (kind, label) in [(Kind::Keyboard, "keyboard"), (Kind::Pointer, "pointer")] {
        let of_kind = |i: &&Input| match kind {
            Kind::Keyboard => i.keyboard,
            Kind::Pointer => i.pointer,
        };
        // A boot-protocol interface counts even before its input node exists.
        let protocol = if kind == Kind::Keyboard { 1 } else { 2 };
        let uses = hw.inputs.iter().filter(of_kind).any(|i| i.usb.as_deref().is_some_and(is_lost))
            || lost.iter().any(|d| {
                d.interfaces.iter().any(|i| (i.class, i.subclass, i.protocol) == (3, 1, protocol))
            });
        let remaining = hw
            .inputs
            .iter()
            .filter(of_kind)
            .filter(|i| !i.usb.as_deref().is_some_and(is_lost))
            .any(|i| reliable(i, kind, hw));
        if uses && !remaining {
            return Some(format!("last working {label}"));
        }
    }
    None
}

/// Ports PortDeck only ever displays.
pub fn read_only(port: &Port) -> Option<&'static str> {
    if port.device.is_none() && !port.disabled {
        match port.connect_type {
            ConnectType::NotUsed => return Some("firmware marks this port as not used"),
            ConnectType::Hardwired => return Some("empty internal port"),
            _ => {}
        }
    }
    // A root-hub socket with a SuperSpeed side only is a firmware artefact.
    let root_ss_only = port.id.contains("/ss/")
        && port.halves.len() == 1
        && port.halves[0].name.starts_with("usb");
    (root_ss_only && port.device.is_none() && !port.disabled)
        .then_some("firmware reports no matching USB 2 side")
}

/// The state of every control on one port.
pub fn actions(hw: &Hardware, port: &Port) -> Vec<ActionState> {
    let lock = lock(hw, port);
    let read_only = read_only(port);
    let warning = port.device.as_ref().and_then(|d| {
        d.subtree()
            .iter()
            .any(|x| hw.default_route.as_ref() == Some(&x.sys))
            .then(|| "This device carries your internet connection.".to_string())
    });
    Action::ALL
        .into_iter()
        .map(|action| {
            let reason =
                unavailable(port, action, lock.as_deref()).or_else(|| read_only.map(String::from));
            ActionState {
                action,
                available: reason.is_none(),
                warning: if reason.is_none() && disruptive(action) {
                    warning.clone()
                } else {
                    None
                },
                reason,
            }
        })
        .collect()
}

pub fn disruptive(action: Action) -> bool {
    use Action::*;
    !matches!(action, Enable | PowerOn | Authorize | Bind | AutosuspendBlock)
}

fn unavailable(port: &Port, action: Action, lock: Option<&str>) -> Option<String> {
    use Action::*;
    if matches!(action, PowerOff | PowerOn | PowerCycle) && !port.power_switching {
        return Some("unsupported: this hub has no per-port power switching".into());
    }
    if matches!(action, Disable | Enable | PowerOff | PowerOn | PowerCycle) && !port.can_disable {
        return Some("unsupported: the kernel offers no port disable here".into());
    }
    if disruptive(action) {
        if let Some(l) = lock {
            return Some(format!("locked: {l}"));
        }
    }
    let device = port.device.as_ref();
    let no_device = || Some("no device on this port".to_string());
    let why = |ok: bool, text: &str| (!ok).then(|| text.to_string());
    match action {
        Disable | PowerOff => why(!port.disabled, "port is already off"),
        Enable | PowerOn => why(port.disabled, "port is already on"),
        PowerCycle => why(!port.disabled, "port is off"),
        _ => match device {
            None => no_device(),
            Some(d) => match action {
                Deauthorize => why(d.authorized, "already deauthorized"),
                Authorize => why(!d.authorized, "already authorized"),
                Reset => why(d.authorized, "device is deauthorized"),
                Unbind => why(
                    d.interfaces.iter().any(|i| i.driver.is_some()),
                    "no interface has a driver",
                ),
                Bind => why(
                    d.interfaces.iter().any(|i| i.driver.is_none()),
                    "every interface already has a driver",
                ),
                AutosuspendAllow => why(d.autosuspend != "auto", "autosuspend is already allowed"),
                AutosuspendBlock => why(d.autosuspend != "on", "autosuspend is already off"),
                Eject if d.block_devices.is_empty() => Some("not a storage device".into()),
                Eject => why(
                    d.block_devices.iter().all(|b| !b.held),
                    "in use by swap, RAID or encryption",
                ),
                _ => None,
            },
        },
    }
}
