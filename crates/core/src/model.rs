//! Data model shared by the daemon, the CLI and the UI (serialised as JSON).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hardware {
    /// Physical ports on the root hubs; external hubs nest below their device.
    pub ports: Vec<Port>,
    /// Keyboards and pointers, USB or not.
    pub inputs: Vec<Input>,
    /// sysfs names of USB devices that hold a system filesystem or swap.
    pub system_disks: Vec<String>,
    /// sysfs name of the USB device carrying the default network route.
    pub default_route: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Port {
    /// Stable id: `<pci address>/<hs|ss>/<port chain>`.
    pub id: String,
    /// The USB 2 and USB 3 sides of the same socket.
    pub halves: Vec<Half>,
    pub connect_type: ConnectType,
    /// True when every half has the port `disable` attribute.
    pub can_disable: bool,
    pub disabled: bool,
    /// The parent hub reports real per-port power switching.
    pub power_switching: bool,
    pub device: Option<Device>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Half {
    /// sysfs port directory, e.g. `usb1-port3` or `1-2-port1`.
    pub name: String,
    pub disabled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectType {
    Hotplug,
    Hardwired,
    NotUsed,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// sysfs device name, e.g. `1-3` or `1-2.4`.
    pub sys: String,
    pub vendor_id: String,
    pub product_id: String,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub class: String,
    pub speed_mbps: String,
    /// Maximum current the device declares. Not a measurement.
    pub max_power_ma: u32,
    pub bus: u32,
    pub devnum: u32,
    pub authorized: bool,
    /// `power/control`: `on` (never suspend) or `auto`.
    pub autosuspend: String,
    pub runtime_status: String,
    pub is_hub: bool,
    pub interfaces: Vec<Interface>,
    pub block_devices: Vec<BlockDevice>,
    pub net_interfaces: Vec<String>,
    /// Ports of this device, when it is a hub.
    pub ports: Vec<Port>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    /// sysfs name, e.g. `1-3:1.0`.
    pub sys: String,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    pub mounts: Vec<String>,
    /// Used by device mapper, RAID or swap; PortDeck will not eject it.
    pub held: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Input {
    pub name: String,
    pub keyboard: bool,
    pub pointer: bool,
    /// sysfs name of the owning USB device, if any.
    pub usb: Option<String>,
    /// Built into the machine on a non-USB bus.
    pub builtin: bool,
}

impl Hardware {
    /// Every port, depth first.
    pub fn all_ports(&self) -> Vec<&Port> {
        fn walk<'a>(ports: &'a [Port], out: &mut Vec<&'a Port>) {
            for p in ports {
                out.push(p);
                if let Some(d) = &p.device {
                    walk(&d.ports, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.ports, &mut out);
        out
    }

    pub fn port(&self, id: &str) -> Option<&Port> {
        self.all_ports().into_iter().find(|p| p.id == id)
    }
}

impl Device {
    /// sysfs names of this device and everything plugged in below it.
    pub fn subtree(&self) -> Vec<&Device> {
        let mut out = vec![self];
        for p in &self.ports {
            if let Some(d) = &p.device {
                out.extend(d.subtree());
            }
        }
        out
    }

    pub fn label(&self) -> String {
        let name = if self.product.is_empty() { "USB device" } else { &self.product };
        format!("{name} ({}:{})", self.vendor_id, self.product_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Disable,
    Enable,
    PowerOff,
    PowerOn,
    PowerCycle,
    Deauthorize,
    Authorize,
    Reset,
    Unbind,
    Bind,
    AutosuspendAllow,
    AutosuspendBlock,
    Eject,
}

impl Action {
    pub const ALL: [Action; 13] = [
        Action::Disable,
        Action::Enable,
        Action::PowerOff,
        Action::PowerOn,
        Action::PowerCycle,
        Action::Deauthorize,
        Action::Authorize,
        Action::Reset,
        Action::Unbind,
        Action::Bind,
        Action::AutosuspendAllow,
        Action::AutosuspendBlock,
        Action::Eject,
    ];

    /// The wire name, e.g. `power_cycle`.
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    pub fn parse(s: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|a| a.name() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionState {
    pub action: Action,
    pub available: bool,
    /// Why it is not available.
    pub reason: Option<String>,
    /// Shown before running an available action.
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PortStatus {
    pub name: Option<String>,
    /// Set when the port is protected from disruptive actions.
    pub lock: Option<String>,
    pub actions: Vec<ActionState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Matcher {
    Device {
        vendor_id: String,
        product_id: String,
        /// Empty matches any serial.
        serial: String,
    },
    Port {
        port: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: u64,
    pub allow: bool,
    pub matcher: Matcher,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Unix seconds.
    pub time: u64,
    pub kind: EventKind,
    pub port: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Connected,
    Disconnected,
    Action,
    Reverted,
    Blocked,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingView {
    pub id: u64,
    pub description: String,
    pub seconds_left: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub hardware: Hardware,
    /// Keyed by port id.
    pub status: std::collections::BTreeMap<String, PortStatus>,
    pub rules: Vec<Rule>,
    pub block_unknown: bool,
    /// Rules are not enforced (after `recover`).
    pub paused: bool,
    pub pending: Vec<PendingView>,
}
