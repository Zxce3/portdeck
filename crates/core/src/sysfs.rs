//! Real hardware backend over sysfs. The root directory is injectable so tests
//! run against a temporary fake tree.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::backend::{Backend, Op};
use crate::model::*;

const USBDEVFS_RESET: libc::c_ulong = 0x5514;
const USBDEVFS_CONTROL: libc::c_ulong = 0xC018_5500;

pub struct SysfsBackend {
    /// `/` in production.
    root: PathBuf,
    /// Hub power switching per hub device, read once per (name, devnum).
    switching: HashMap<(String, u32), bool>,
}

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn link_name(p: impl AsRef<Path>) -> Option<String> {
    let t = fs::read_link(p).ok()?;
    Some(t.file_name()?.to_string_lossy().into_owned())
}

fn entries(p: impl AsRef<Path>) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(p)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// `1-2`, `1-2.4`, `usb1`
pub fn valid_device(s: &str) -> bool {
    if let Some(n) = s.strip_prefix("usb") {
        return is_num(n);
    }
    s.split_once('-').is_some_and(|(bus, chain)| is_num(bus) && chain.split('.').all(is_num))
}

/// `1-2:1.0`
pub fn valid_interface(s: &str) -> bool {
    s.split_once(':').is_some_and(|(dev, i)| {
        valid_device(dev) && i.split_once('.').is_some_and(|(c, n)| is_num(c) && is_num(n))
    })
}

/// `usb1-port3`, `1-2-port4`
pub fn valid_port(s: &str) -> bool {
    s.rsplit_once("-port").is_some_and(|(hub, n)| valid_device(hub) && is_num(n))
}

fn valid_driver(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_num(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit())
}

/// sysfs name of the hub interface that owns the ports of `hub`.
fn hub_interface(hub: &str) -> String {
    match hub.strip_prefix("usb") {
        Some(bus) => format!("{bus}-0:1.0"),
        None => format!("{hub}:1.0"),
    }
}

/// `usb1-port3` -> (`usb1`, 3)
fn split_port(port: &str) -> Option<(&str, u32)> {
    let (hub, n) = port.rsplit_once("-port")?;
    Some((hub, n.parse().ok()?))
}

/// Does the capability bitmap (space separated hex words, high first) have `bit`?
fn has_bit(bitmap: &str, bit: usize) -> bool {
    let words: Vec<&str> = bitmap.split_whitespace().collect();
    let width = usize::BITS as usize;
    words
        .iter()
        .rev()
        .nth(bit / width)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (bit % width) & 1 == 1)
}

impl SysfsBackend {
    pub fn new() -> Self {
        Self::with_root("/")
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), switching: HashMap::new() }
    }

    fn sys(&self, rel: &str) -> PathBuf {
        self.root.join("sys").join(rel)
    }

    fn usb(&self, name: &str) -> PathBuf {
        self.sys("bus/usb/devices").join(name)
    }

    fn port_dir(&self, port: &str) -> Option<PathBuf> {
        let (hub, _) = split_port(port)?;
        Some(self.usb(hub).join(hub_interface(hub)).join(port))
    }

    /// PCI (or platform) address of the controller behind a root hub.
    fn controller(&self, root_hub: &str) -> String {
        fs::canonicalize(self.usb(root_hub))
            .ok()
            .and_then(|p| p.parent()?.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| root_hub.to_string())
    }

    /// Read the hub descriptor: is per-port power switching advertised?
    fn power_switching(&mut self, hub: &str) -> bool {
        let dir = self.usb(hub);
        let devnum: u32 = read(dir.join("devnum")).parse().unwrap_or(0);
        let key = (hub.to_string(), devnum);
        if let Some(v) = self.switching.get(&key) {
            return *v;
        }
        // Test trees provide the answer as a file; real sysfs never has it.
        let value = if self.root != Path::new("/") {
            read(dir.join("mock_ppps")) == "1"
        } else {
            let bus: u32 = read(dir.join("busnum")).parse().unwrap_or(0);
            let superspeed = read(dir.join("speed")).parse::<u32>().unwrap_or(0) >= 5000;
            match hub_characteristics(bus, devnum, superspeed) {
                Some(c) => c & 0x3 == 0x1,
                // Not readable (unprivileged): do not cache, claim nothing.
                None => return false,
            }
        };
        self.switching.insert(key, value);
        value
    }

    fn scan_hub_ports(&mut self, hub: &str, controller: &str) -> Vec<Port> {
        let ifdir = self.usb(hub).join(hub_interface(hub));
        let count: u32 = read(self.usb(hub).join("maxchild")).parse().unwrap_or(0);
        let speed: u32 = read(self.usb(hub).join("speed")).parse().unwrap_or(0);
        let side = if speed >= 5000 { "ss" } else { "hs" };
        let switching = self.power_switching(hub);
        let chain_prefix = hub.split_once('-').map(|(_, c)| format!("{c}.")).unwrap_or_default();
        let mut ports = Vec::new();
        for n in 1..=count {
            let name = format!("{hub}-port{n}");
            let dir = ifdir.join(&name);
            if !dir.exists() {
                continue;
            }
            let disable = dir.join("disable");
            let disabled = read(&disable) == "1";
            let device = link_name(dir.join("device"))
                .filter(|d| valid_device(d))
                .map(|d| self.scan_device(&d, controller));
            ports.push(Port {
                id: format!("{controller}/{side}/{chain_prefix}{n}"),
                connect_type: match read(dir.join("connect_type")).as_str() {
                    "hotplug" => ConnectType::Hotplug,
                    "hardwired" => ConnectType::Hardwired,
                    "not used" => ConnectType::NotUsed,
                    _ => ConnectType::Unknown,
                },
                can_disable: disable.exists(),
                disabled,
                power_switching: switching,
                device,
                halves: vec![Half { name, disabled }],
            });
        }
        ports
    }

    fn scan_device(&mut self, name: &str, controller: &str) -> Device {
        let dir = self.usb(name);
        let attr = |a: &str| read(dir.join(a));
        let interfaces: Vec<Interface> = entries(&dir)
            .into_iter()
            .filter(|e| e.starts_with(&format!("{name}:")) && valid_interface(e))
            .map(|e| {
                let i = dir.join(&e);
                let hex = |a: &str| u8::from_str_radix(&read(i.join(a)), 16).unwrap_or(0);
                Interface {
                    class: hex("bInterfaceClass"),
                    subclass: hex("bInterfaceSubClass"),
                    protocol: hex("bInterfaceProtocol"),
                    driver: link_name(i.join("driver")),
                    sys: e,
                }
            })
            .collect();
        let is_hub = attr("bDeviceClass") == "09";
        let ports = if is_hub { self.scan_hub_ports(name, controller) } else { Vec::new() };
        let class_code = match u8::from_str_radix(&attr("bDeviceClass"), 16).unwrap_or(0) {
            0x00 | 0xef => interfaces.first().map(|i| i.class).unwrap_or(0),
            c => c,
        };
        Device {
            sys: name.to_string(),
            vendor_id: attr("idVendor"),
            product_id: attr("idProduct"),
            manufacturer: attr("manufacturer"),
            product: attr("product"),
            serial: attr("serial"),
            class: class_name(class_code).to_string(),
            speed_mbps: attr("speed"),
            max_power_ma: attr("bMaxPower").trim_end_matches("mA").parse().unwrap_or(0),
            bus: attr("busnum").parse().unwrap_or(0),
            devnum: attr("devnum").parse().unwrap_or(0),
            authorized: attr("authorized") != "0",
            autosuspend: attr("power/control"),
            runtime_status: attr("power/runtime_status"),
            is_hub,
            interfaces,
            block_devices: Vec::new(),
            net_interfaces: Vec::new(),
            ports,
        }
    }

    /// Innermost USB device in the sysfs path of a class device.
    fn owning_usb(&self, class_dev: &Path) -> Option<String> {
        let real = fs::canonicalize(class_dev).ok()?;
        real.components()
            .rev()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .find(|c| valid_device(c) && !c.starts_with("usb"))
    }

    fn scan_inputs(&self) -> Vec<Input> {
        let mut out = Vec::new();
        for name in entries(self.sys("class/input")) {
            if !name.starts_with("input") {
                continue;
            }
            let dir = self.sys("class/input").join(&name);
            let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            // uinput / uhid devices are software; never count them as a way in.
            if real.to_string_lossy().contains("/devices/virtual/") {
                continue;
            }
            let caps = |c: &str| read(dir.join("capabilities").join(c));
            let (key, rel, abs) = (caps("key"), caps("rel"), caps("abs"));
            // ESC-row letters, Enter, Space: a keyboard you can type on.
            let keyboard = [30, 44, 28, 57].iter().all(|&b| has_bit(&key, b));
            let mouse = has_bit(&rel, 0) && has_bit(&rel, 1) && has_bit(&key, 0x110);
            let touchpad = has_bit(&abs, 0) && has_bit(&key, 0x145);
            let pointer = mouse || touchpad;
            if !keyboard && !pointer {
                continue;
            }
            let usb = self.owning_usb(&dir);
            out.push(Input {
                name: read(dir.join("name")),
                keyboard,
                pointer,
                builtin: usb.is_none(),
                usb,
            });
        }
        out
    }

    /// Mount points per `major:minor`, plus active swap partition names.
    fn mounts(&self) -> (HashMap<String, Vec<String>>, Vec<String>) {
        let mut by_dev: HashMap<String, Vec<String>> = HashMap::new();
        // PID 1's view, so a sandboxed daemon still sees the host mounts.
        let mut table = read(self.root.join("proc/1/mountinfo"));
        if table.is_empty() {
            table = read(self.root.join("proc/self/mountinfo"));
        }
        // Filesystems such as btrfs report an anonymous device number, so also
        // key by the source's basename.
        for line in table.lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let Some(sep) = f.iter().position(|x| *x == "-") else { continue };
            if f.len() <= sep + 2 {
                continue;
            }
            let mountpoint = unescape(f[4]);
            by_dev.entry(f[2].to_string()).or_default().push(mountpoint.clone());
            if let Some(src) = f[sep + 2].strip_prefix("/dev/") {
                let src = src.rsplit('/').next().unwrap_or(src).to_string();
                by_dev.entry(src).or_default().push(mountpoint);
            }
        }
        let swaps = read(self.root.join("proc/swaps"))
            .lines()
            .skip(1)
            .filter_map(|l| l.split_whitespace().next()?.rsplit('/').next().map(String::from))
            .collect();
        (by_dev, swaps)
    }

    /// USB devices under a block device, following dm / md `slaves`.
    fn block_usb(&self, name: &str, depth: u32) -> Vec<String> {
        let dir = self.sys("class/block").join(name);
        let mut out: Vec<String> = self.owning_usb(&dir).into_iter().collect();
        if depth < 4 {
            for s in entries(dir.join("slaves")) {
                out.extend(self.block_usb(&s, depth + 1));
            }
        }
        out
    }

    fn default_route_iface(&self) -> Option<String> {
        read(self.root.join("proc/net/route"))
            .lines()
            .skip(1)
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f.get(1) == Some(&"00000000"))
                    .then(|| Some((f.get(6)?.parse::<u32>().ok()?, f[0].to_string())))?
            })
            .min()
            .map(|(_, i)| i)
    }

    fn write_attr(&self, path: PathBuf, value: &str) -> Result<(), String> {
        // Never create files: the attribute must already exist.
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut f| f.write_all(value.as_bytes()))
            .map_err(|e| format!("{}: {e}", path.display()))
    }
}

impl Default for SysfsBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn unescape(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn class_name(c: u8) -> &'static str {
    match c {
        0x01 => "Audio",
        0x02 | 0x0a => "Communications",
        0x03 => "Human interface",
        0x06 => "Imaging",
        0x07 => "Printer",
        0x08 => "Mass storage",
        0x09 => "Hub",
        0x0b => "Smart card",
        0x0e => "Video",
        0xe0 => "Wireless",
        0xef => "Miscellaneous",
        0xfe => "Application specific",
        0xff => "Vendor specific",
        _ => "Unknown",
    }
}

/// GET_DESCRIPTOR(hub) through usbfs. Needs root.
fn hub_characteristics(bus: u32, devnum: u32, superspeed: bool) -> Option<u16> {
    #[repr(C)]
    struct Ctrl {
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
        timeout: u32,
        data: *mut u8,
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/bus/usb/{bus:03}/{devnum:03}"))
        .ok()?;
    let mut buf = [0u8; 16];
    let mut ctrl = Ctrl {
        request_type: 0xa0,
        request: 6,
        value: if superspeed { 0x2a00 } else { 0x2900 },
        index: 0,
        length: buf.len() as u16,
        timeout: 500,
        data: buf.as_mut_ptr(),
    };
    // SAFETY: `ctrl` matches struct usbdevfs_ctrltransfer and `buf` outlives the call.
    let n = unsafe { libc::ioctl(f.as_raw_fd(), USBDEVFS_CONTROL as _, &mut ctrl) };
    (n >= 5).then(|| u16::from_le_bytes([buf[3], buf[4]]))
}

impl Backend for SysfsBackend {
    fn scan(&mut self) -> Result<Hardware, String> {
        let names = entries(self.sys("bus/usb/devices"));
        if !self.sys("bus/usb/devices").is_dir() {
            return Err("USB sysfs tree not found".into());
        }
        let mut ports: Vec<Port> = Vec::new();
        // peer port name -> index in `ports`
        let mut peers: HashMap<String, usize> = HashMap::new();
        let mut roots: Vec<(u32, String)> = names
            .iter()
            .filter_map(|n| Some((n.strip_prefix("usb")?.parse().ok()?, n.clone())))
            .collect();
        roots.sort();
        for (_, hub) in roots {
            let controller = self.controller(&hub);
            for port in self.scan_hub_ports(&hub, &controller) {
                let name = port.halves[0].name.clone();
                if let Some(&i) = peers.get(&name) {
                    merge(&mut ports[i], port);
                    continue;
                }
                if let Some(peer) = self.port_dir(&name).and_then(|d| link_name(d.join("peer"))) {
                    peers.insert(peer, ports.len());
                }
                ports.push(port);
            }
        }

        let (mounts, swaps) = self.mounts();
        let mut blocks: HashMap<String, Vec<BlockDevice>> = HashMap::new();
        let mut system_disks = Vec::new();
        for name in entries(self.sys("class/block")) {
            let dir = self.sys("class/block").join(&name);
            let mut m = mounts.get(&read(dir.join("dev"))).cloned().unwrap_or_default();
            m.extend(mounts.get(&name).cloned().unwrap_or_default());
            m.sort();
            m.dedup();
            let swap = swaps.contains(&name);
            let held = swap || !entries(dir.join("holders")).is_empty();
            let usb = self.block_usb(&name, 0);
            let system = swap
                || m.iter().any(|p| {
                    matches!(p.as_str(), "/" | "/usr" | "/var" | "/home")
                        || p == "/boot"
                        || p.starts_with("/boot/")
                });
            if system {
                system_disks.extend(usb.clone());
            }
            if let Some(owner) = self.owning_usb(&dir) {
                blocks.entry(owner).or_default().push(BlockDevice { name, mounts: m, held });
            }
        }
        system_disks.sort();
        system_disks.dedup();

        let route = self.default_route_iface();
        let mut nets: HashMap<String, Vec<String>> = HashMap::new();
        let mut default_route = None;
        for iface in entries(self.sys("class/net")) {
            if let Some(owner) = self.owning_usb(&self.sys("class/net").join(&iface)) {
                if route.as_deref() == Some(iface.as_str()) {
                    default_route = Some(owner.clone());
                }
                nets.entry(owner).or_default().push(iface);
            }
        }
        for p in &mut ports {
            attach(p, &blocks, &nets);
        }
        Ok(Hardware { ports, inputs: self.scan_inputs(), system_disks, default_route })
    }

    fn apply(&mut self, op: &Op) -> Result<(), String> {
        let bad = |s: &str| Err(format!("invalid sysfs name: {s:?}"));
        match op {
            Op::PortDisable { port, disable } => {
                if !valid_port(port) {
                    return bad(port);
                }
                let dir = self.port_dir(port).ok_or("bad port")?;
                self.write_attr(dir.join("disable"), if *disable { "1" } else { "0" })
            }
            Op::Authorize { device, authorize } => {
                if !valid_device(device) {
                    return bad(device);
                }
                let p = self.usb(device).join("authorized");
                self.write_attr(p, if *authorize { "1" } else { "0" })
            }
            Op::Autosuspend { device, auto } => {
                if !valid_device(device) {
                    return bad(device);
                }
                let p = self.usb(device).join("power/control");
                self.write_attr(p, if *auto { "auto" } else { "on" })
            }
            Op::Unbind { interface, driver } => {
                if !valid_interface(interface) || !valid_driver(driver) {
                    return bad(interface);
                }
                let p = self.sys("bus/usb/drivers").join(driver).join("unbind");
                self.write_attr(p, interface)
            }
            Op::Probe { interface } => {
                if !valid_interface(interface) {
                    return bad(interface);
                }
                self.write_attr(self.sys("bus/usb/drivers_probe"), interface)
            }
            Op::Remove { device } => {
                if !valid_device(device) || device.starts_with("usb") {
                    return bad(device);
                }
                self.write_attr(self.usb(device).join("remove"), "1")
            }
            Op::Reset { bus, devnum } => {
                let f = fs::OpenOptions::new()
                    .write(true)
                    .open(self.root.join(format!("dev/bus/usb/{bus:03}/{devnum:03}")))
                    .map_err(|e| format!("cannot open device: {e}"))?;
                // SAFETY: USBDEVFS_RESET takes no argument.
                let r = unsafe { libc::ioctl(f.as_raw_fd(), USBDEVFS_RESET as _) };
                if r < 0 {
                    return Err(format!("reset failed: {}", std::io::Error::last_os_error()));
                }
                Ok(())
            }
            Op::Unmount { mountpoint } => {
                let c = std::ffi::CString::new(mountpoint.as_str()).map_err(|e| e.to_string())?;
                // SAFETY: valid C string. No lazy or force flags: busy means failure.
                if unsafe { libc::umount2(c.as_ptr(), libc::UMOUNT_NOFOLLOW) } != 0 {
                    return Err(format!(
                        "cannot unmount {mountpoint}: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                Ok(())
            }
        }
    }
}

fn merge(into: &mut Port, other: Port) {
    into.halves.extend(other.halves);
    into.can_disable &= other.can_disable;
    into.disabled |= other.disabled;
    into.power_switching &= other.power_switching;
    // A device enumerates on one side only, except hubs, which appear on both.
    match (&mut into.device, other.device) {
        (None, d) => into.device = d,
        (Some(a), Some(b)) => {
            // Both sides of a hub number their ports alike.
            let number = |p: &Port| p.id.rsplit(['/', '.']).next().map(String::from);
            for port in b.ports {
                match a.ports.iter_mut().find(|x| number(x) == number(&port)) {
                    Some(x) => merge(x, port),
                    None => a.ports.push(port),
                }
            }
        }
        _ => {}
    }
}

fn attach(
    p: &mut Port,
    blocks: &HashMap<String, Vec<BlockDevice>>,
    nets: &HashMap<String, Vec<String>>,
) {
    if let Some(d) = &mut p.device {
        d.block_devices = blocks.get(&d.sys).cloned().unwrap_or_default();
        d.net_interfaces = nets.get(&d.sys).cloned().unwrap_or_default();
        for c in &mut d.ports {
            attach(c, blocks, nets);
        }
    }
}

#[cfg(test)]
mod tests;
