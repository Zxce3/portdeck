//! Applies controls and rules to a `Backend`, with auto-revert.
//!
//! Time is passed in as monotonic milliseconds so tests control it.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::{Backend, Op};
use crate::model::*;
use crate::safety;
use crate::store::{Change, Saved, Store};

pub const REVERT_MS: u64 = 15_000;
const POWER_CYCLE_MS: u64 = 2_000;
const HISTORY_LIMIT: usize = 500;
const NAME_LIMIT: usize = 64;

#[derive(Debug, Clone)]
enum Undo {
    Changes(Vec<Change>),
    Rule(u64),
}

struct Pending {
    id: u64,
    owner: u32,
    port: Option<String>,
    description: String,
    deadline: u64,
    undo: Undo,
}

pub struct Engine {
    backend: Box<dyn Backend>,
    store: Store,
    saved: Saved,
    hw: Hardware,
    history: Vec<Event>,
    /// Events not yet handed to the caller.
    fresh: Vec<Event>,
    pending: Vec<Pending>,
    next_pending: u64,
    /// Second half of a power cycle: (due, change to undo).
    timers: Vec<(u64, Change)>,
    /// Ports already reported as "rule not applied".
    skipped: Vec<String>,
}

fn identity(d: &Device) -> (&str, &str, &str) {
    (&d.vendor_id, &d.product_id, &d.serial)
}

fn matches(rule: &Rule, port: &str, d: &Device) -> bool {
    match &rule.matcher {
        Matcher::Device { vendor_id, product_id, serial } => {
            *vendor_id == d.vendor_id
                && *product_id == d.product_id
                && (serial.is_empty() || *serial == d.serial)
        }
        Matcher::Port { port: p } => p == port,
    }
}

impl Engine {
    /// Loads saved state, undoes leftovers from a previous run, applies rules.
    pub fn new(backend: Box<dyn Backend>, store: Store) -> Result<Self, String> {
        let mut e = Self::open(backend, store)?;
        e.restore();
        e.enforce();
        e.fresh.clear();
        Ok(e)
    }

    /// Loads saved state without writing to the hardware.
    pub fn open(backend: Box<dyn Backend>, store: Store) -> Result<Self, String> {
        let mut saved = store.load_state();
        // A rule nobody confirmed does not outlive the daemon.
        let unconfirmed = std::mem::take(&mut saved.unconfirmed);
        saved.rules.retain(|r| !unconfirmed.contains(&r.id));
        let history = store.load_history();
        let mut e = Engine {
            backend,
            store,
            saved,
            hw: Hardware::default(),
            history,
            fresh: Vec::new(),
            pending: Vec::new(),
            next_pending: 1,
            timers: Vec::new(),
            skipped: Vec::new(),
        };
        e.hw = e.backend.scan()?;
        e.save()?;
        Ok(e)
    }

    fn log(&mut self, kind: EventKind, port: &str, message: impl Into<String>) {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let event = Event { time, kind, port: port.to_string(), message: message.into() };
        self.history.push(event.clone());
        if self.history.len() > HISTORY_LIMIT {
            self.history.drain(..self.history.len() - HISTORY_LIMIT);
        }
        self.fresh.push(event);
        if let Err(e) = self.store.save_history(&self.history) {
            eprintln!("portdeck: {e}");
        }
    }

    fn save(&mut self) -> Result<(), String> {
        self.store.save_state(&self.saved)
    }

    fn port_label(&self, id: &str) -> String {
        self.saved.names.get(id).cloned().unwrap_or_else(|| id.to_string())
    }

    pub fn history(&self) -> &[Event] {
        &self.history
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.fresh)
    }

    pub fn snapshot(&self, now: u64) -> Snapshot {
        let status = self
            .hw
            .all_ports()
            .into_iter()
            .map(|p| {
                let mut actions = safety::actions(&self.hw, p);
                if self.blocked(p) {
                    for a in actions.iter_mut().filter(|a| a.action == Action::Authorize) {
                        a.available = false;
                        a.reason = Some("blocked by a rule".into());
                    }
                }
                let status = PortStatus {
                    name: self.saved.names.get(&p.id).cloned(),
                    lock: safety::lock(&self.hw, p),
                    actions,
                };
                (p.id.clone(), status)
            })
            .collect();
        Snapshot {
            hardware: self.hw.clone(),
            status,
            rules: self.saved.rules.clone(),
            block_unknown: self.saved.block_unknown,
            paused: self.saved.paused,
            pending: self
                .pending
                .iter()
                .map(|p| PendingView {
                    id: p.id,
                    description: p.description.clone(),
                    seconds_left: p.deadline.saturating_sub(now).div_ceil(1000),
                })
                .collect(),
        }
    }

    /// Rescan, record hotplug events and apply rules. Returns true on change.
    pub fn refresh(&mut self) -> Result<bool, String> {
        let new = self.backend.scan()?;
        if new == self.hw {
            return Ok(false);
        }
        let old = std::mem::replace(&mut self.hw, new);
        let mut gone = Vec::new();
        let mut came = Vec::new();
        for p in old.all_ports() {
            if let Some(d) = &p.device {
                let now = self.hw.port(&p.id).and_then(|q| q.device.as_ref());
                if now.map(identity) != Some(identity(d)) {
                    gone.push((p.id.clone(), d.label()));
                }
            }
        }
        for p in self.hw.all_ports() {
            if let Some(d) = &p.device {
                let before = old.port(&p.id).and_then(|q| q.device.as_ref());
                if before.map(identity) != Some(identity(d)) {
                    came.push((p.id.clone(), d.label()));
                }
            }
        }
        for (port, label) in gone {
            self.skipped.retain(|p| *p != port);
            // A device that left takes its per-device changes with it, unless
            // the port itself is off (that is why it left).
            let off = self.hw.port(&port).is_some_and(|p| p.disabled);
            if !off {
                self.saved
                    .changes
                    .retain(|c| c.port() != port || matches!(c, Change::PortDisabled { .. }));
                self.save()?;
            }
            let msg = format!("{label} disconnected from {}", self.port_label(&port));
            self.log(EventKind::Disconnected, &port, msg);
        }
        for (port, label) in came {
            let msg = format!("{label} connected to {}", self.port_label(&port));
            self.log(EventKind::Connected, &port, msg);
        }
        self.enforce();
        Ok(true)
    }

    fn rescan(&mut self) {
        if let Err(e) = self.refresh() {
            self.log(EventKind::Error, "", e);
        }
    }

    // ---- controls ----

    /// Returns the pending id when the action will revert unless confirmed.
    pub fn perform(
        &mut self,
        port_id: &str,
        action: Action,
        interface: Option<u8>,
        owner: u32,
        now: u64,
    ) -> Result<Option<u64>, String> {
        self.refresh()?;
        let port = self.hw.port(port_id).ok_or("unknown port")?.clone();
        if self.pending.iter().any(|p| p.port.as_deref() == Some(port_id))
            || self.timers.iter().any(|(_, c)| c.port() == port_id)
        {
            return Err("this port has an unfinished action; confirm or revert it first".into());
        }
        let state = self.snapshot(now).status[port_id]
            .actions
            .iter()
            .find(|a| a.action == action)
            .cloned()
            .ok_or("unknown action")?;
        if !state.available {
            return Err(state.reason.unwrap_or_else(|| "not available".into()));
        }
        if interface.is_some() && !matches!(action, Action::Unbind | Action::Bind) {
            return Err("this action takes no interface".into());
        }
        let result = self.run(&port, action, interface, now);
        let name = self.port_label(port_id);
        let verb = action.name().replace('_', " ");
        match result {
            Ok(undo) => {
                self.log(EventKind::Action, port_id, format!("{verb} on {name}"));
                self.rescan();
                Ok(undo.map(|changes| {
                    self.add_pending(
                        owner,
                        Some(port_id),
                        format!("{verb} on {name}"),
                        now,
                        Undo::Changes(changes),
                    )
                }))
            }
            Err(e) => {
                self.log(EventKind::Error, port_id, format!("{verb} on {name} failed: {e}"));
                self.rescan();
                Err(e)
            }
        }
    }

    /// Record the change before writing, so a crash can still be undone.
    fn change(&mut self, change: Change, op: Op) -> Result<(), String> {
        let added = !self.saved.changes.contains(&change);
        if added {
            self.saved.changes.push(change.clone());
            self.save()?;
        }
        if let Err(e) = self.backend.apply(&op) {
            if added {
                self.saved.changes.retain(|c| *c != change);
                self.save()?;
            }
            return Err(e);
        }
        Ok(())
    }

    fn forget(&mut self, f: impl Fn(&Change) -> bool) -> Result<(), String> {
        self.saved.changes.retain(|c| !f(c));
        self.save()
    }

    fn disable_port(&mut self, port: &Port) -> Result<Change, String> {
        let change = Change::PortDisabled {
            port: port.id.clone(),
            halves: port.halves.iter().map(|h| h.name.clone()).collect(),
        };
        for half in &port.halves {
            let op = Op::PortDisable { port: half.name.clone(), disable: true };
            if let Err(e) = self.change(change.clone(), op) {
                // Do not leave one side of the socket off.
                self.undo(&change);
                return Err(e);
            }
        }
        Ok(change)
    }

    fn run(
        &mut self,
        port: &Port,
        action: Action,
        interface: Option<u8>,
        now: u64,
    ) -> Result<Option<Vec<Change>>, String> {
        use Action::*;
        let id = port.id.clone();
        let device = || port.device.clone().ok_or("no device on this port".to_string());
        match action {
            Disable | PowerOff => Ok(Some(vec![self.disable_port(port)?])),
            Enable | PowerOn => {
                for half in &port.halves {
                    self.backend
                        .apply(&Op::PortDisable { port: half.name.clone(), disable: false })?;
                }
                self.forget(|c| matches!(c, Change::PortDisabled { port, .. } if *port == id))?;
                Ok(None)
            }
            PowerCycle => {
                let change = self.disable_port(port)?;
                self.timers.push((now + POWER_CYCLE_MS, change));
                Ok(None)
            }
            Deauthorize => {
                let change = Change::Deauthorized { port: id, by_rule: false };
                let op = Op::Authorize { device: device()?.sys, authorize: false };
                self.change(change.clone(), op)?;
                Ok(Some(vec![change]))
            }
            Authorize => {
                self.backend.apply(&Op::Authorize { device: device()?.sys, authorize: true })?;
                self.forget(|c| matches!(c, Change::Deauthorized { port, .. } if *port == id))?;
                Ok(None)
            }
            Reset => {
                let d = device()?;
                self.backend.apply(&Op::Reset { bus: d.bus, devnum: d.devnum })?;
                Ok(None)
            }
            Unbind | Bind => {
                let d = device()?;
                let bind = action == Bind;
                let targets: Vec<(String, Option<String>, String)> = d
                    .interfaces
                    .iter()
                    .filter_map(|i| {
                        // `1-3:1.0` -> config.number `1.0`
                        let suffix = i.sys.split_once(':')?.1.to_string();
                        let number: u8 = suffix.split_once('.')?.1.parse().ok()?;
                        (interface.is_none_or(|n| n == number) && i.driver.is_none() == bind)
                            .then(|| (i.sys.clone(), i.driver.clone(), suffix))
                    })
                    .collect();
                if targets.is_empty() {
                    return Err("no matching interface".into());
                }
                let mut done = Vec::new();
                let mut failed = None;
                for (sys, driver, suffix) in targets {
                    // Unbinding one interface can release its siblings.
                    let result = match driver {
                        Some(driver) => {
                            let change = Change::Unbound { port: id.clone(), interface: suffix };
                            let r =
                                self.change(change.clone(), Op::Unbind { interface: sys, driver });
                            if r.is_ok() {
                                done.push(change);
                            }
                            r
                        }
                        None => self.backend.apply(&Op::Probe { interface: sys }).and_then(|()| {
                            self.forget(|c| {
                                matches!(c, Change::Unbound { port, interface }
                                    if *port == id && *interface == suffix)
                            })
                        }),
                    };
                    if let Err(e) = result {
                        failed = Some(e);
                    }
                }
                match failed {
                    Some(e) if done.is_empty() => Err(e),
                    _ => Ok((!bind).then_some(done)),
                }
            }
            AutosuspendAllow | AutosuspendBlock => {
                let d = device()?;
                let auto = action == AutosuspendAllow;
                let op = Op::Autosuspend { device: d.sys, auto };
                // Keep the value from before the first change for restore.
                let known = self
                    .saved
                    .changes
                    .iter()
                    .any(|c| matches!(c, Change::Autosuspend { port, .. } if *port == id));
                if known {
                    self.backend.apply(&op)?;
                } else {
                    let was_auto = d.autosuspend == "auto";
                    self.change(Change::Autosuspend { port: id, was_auto }, op)?;
                }
                Ok(None)
            }
            Eject => {
                let d = device()?;
                let mut mounts: Vec<String> =
                    d.block_devices.iter().flat_map(|b| b.mounts.clone()).collect();
                // Deepest first, so nested mounts come off before their parents.
                mounts.sort_by_key(|m| std::cmp::Reverse(m.len()));
                mounts.dedup();
                for mountpoint in mounts {
                    self.backend.apply(&Op::Unmount { mountpoint })?;
                }
                let after = self.backend.scan()?;
                let still_mounted = after
                    .port(&id)
                    .and_then(|p| p.device.as_ref())
                    .is_some_and(|d| d.block_devices.iter().any(|b| !b.mounts.is_empty()));
                if still_mounted {
                    return Err("still mounted; not powering down".into());
                }
                self.backend.apply(&Op::Remove { device: d.sys })?;
                Ok(None)
            }
        }
    }

    /// Undo one change against the current hardware. Keeps it on failure.
    fn undo(&mut self, change: &Change) -> bool {
        let device = self.hw.port(change.port()).and_then(|p| p.device.clone());
        let ops: Vec<Op> = match change {
            Change::PortDisabled { halves, .. } => {
                halves.iter().map(|h| Op::PortDisable { port: h.clone(), disable: false }).collect()
            }
            Change::Deauthorized { .. } => device
                .map(|d| Op::Authorize { device: d.sys, authorize: true })
                .into_iter()
                .collect(),
            Change::Unbound { interface, .. } => device
                .map(|d| Op::Probe { interface: format!("{}:{interface}", d.sys) })
                .filter(|op| {
                    // Already bound again: nothing to do.
                    !matches!(op, Op::Probe { interface } if self.hw.all_ports().iter().any(|p| {
                        p.device.as_ref().is_some_and(|d| {
                            d.interfaces.iter().any(|i| i.sys == *interface && i.driver.is_some())
                        })
                    }))
                })
                .into_iter()
                .collect(),
            Change::Autosuspend { was_auto, .. } => device
                .map(|d| Op::Autosuspend { device: d.sys, auto: *was_auto })
                .into_iter()
                .collect(),
        };
        let mut ok = true;
        for op in ops {
            if let Err(e) = self.backend.apply(&op) {
                self.log(EventKind::Error, change.port(), format!("could not restore: {e}"));
                ok = false;
            }
        }
        if ok {
            self.saved.changes.retain(|c| c != change);
            if let Err(e) = self.save() {
                self.log(EventKind::Error, change.port(), e);
            }
        }
        ok
    }

    fn add_pending(
        &mut self,
        owner: u32,
        port: Option<&str>,
        description: String,
        now: u64,
        undo: Undo,
    ) -> u64 {
        let id = self.next_pending;
        self.next_pending += 1;
        self.pending.push(Pending {
            id,
            owner,
            port: port.map(String::from),
            description,
            deadline: now + REVERT_MS,
            undo,
        });
        id
    }

    fn find_pending(&self, id: u64, owner: u32) -> Result<usize, String> {
        let i = self
            .pending
            .iter()
            .position(|p| p.id == id)
            .ok_or("nothing to confirm; it may have reverted already")?;
        if owner != 0 && self.pending[i].owner != owner {
            return Err("another user started this action".into());
        }
        Ok(i)
    }

    pub fn confirm(&mut self, id: u64, owner: u32, now: u64) -> Result<(), String> {
        let i = self.find_pending(id, owner)?;
        // Too late counts as not confirmed, even before the next tick.
        if now >= self.pending[i].deadline {
            self.tick(now);
            return Err("too late; the action was reverted".into());
        }
        let p = self.pending.remove(i);
        if let Undo::Rule(rule) = p.undo {
            self.saved.unconfirmed.retain(|r| *r != rule);
            self.save()?;
        }
        Ok(())
    }

    pub fn revert(&mut self, id: u64, owner: u32) -> Result<(), String> {
        let i = self.find_pending(id, owner)?;
        let p = self.pending.remove(i);
        self.run_undo(p);
        Ok(())
    }

    fn run_undo(&mut self, p: Pending) {
        let port = p.port.clone().unwrap_or_default();
        self.log(EventKind::Reverted, &port, format!("reverted: {}", p.description));
        match &p.undo {
            Undo::Changes(changes) => {
                for c in changes {
                    self.undo(c);
                    // Later undos need the device back; this also records it.
                    self.rescan();
                }
            }
            Undo::Rule(id) => {
                self.saved.rules.retain(|r| r.id != *id);
                self.saved.unconfirmed.retain(|r| r != id);
                let _ = self.save();
                self.enforce();
            }
        }
        self.rescan();
    }

    /// Run due auto-reverts and power-cycle second halves. True if any ran.
    pub fn tick(&mut self, now: u64) -> bool {
        let mut ran = false;
        while let Some(i) = self.pending.iter().position(|p| now >= p.deadline) {
            let p = self.pending.remove(i);
            self.run_undo(p);
            ran = true;
        }
        while let Some(i) = self.timers.iter().position(|(due, _)| now >= *due) {
            let (_, change) = self.timers.remove(i);
            self.undo(&change);
            self.rescan();
            ran = true;
        }
        ran
    }

    /// Next time `tick` has something to do.
    pub fn next_deadline(&self) -> Option<u64> {
        self.pending.iter().map(|p| p.deadline).chain(self.timers.iter().map(|t| t.0)).min()
    }

    /// Undo everything PortDeck changed. Used on daemon stop and start.
    pub fn restore(&mut self) {
        self.pending.clear();
        self.timers.clear();
        // Ports first: that brings devices back for the per-device undos.
        let mut changes = self.saved.changes.clone();
        changes.sort_by_key(|c| !matches!(c, Change::PortDisabled { .. }));
        for c in changes {
            self.undo(&c);
            if let Ok(hw) = self.backend.scan() {
                self.hw = hw;
            }
        }
    }

    /// Emergency: re-enable everything, even changes PortDeck did not make, and
    /// stop enforcing rules until `resume`.
    pub fn recover(&mut self) -> Result<(), String> {
        self.saved.paused = true;
        self.save()?;
        let before = self.hw.clone();
        self.restore();
        let errors = recover_hardware(self.backend.as_mut());
        self.log(EventKind::Action, "", "recovery: everything re-enabled, rules paused");
        // Compare with the state before recovery so returning devices are recorded.
        self.hw = before;
        self.rescan();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    // ---- names and rules ----

    pub fn set_name(&mut self, port: &str, name: &str) -> Result<(), String> {
        if self.hw.port(port).is_none() && !self.saved.names.contains_key(port) {
            return Err("unknown port".into());
        }
        let name = name.trim();
        if name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
            return Err(format!("names are at most {NAME_LIMIT} printable characters"));
        }
        if name.is_empty() {
            self.saved.names.remove(port);
        } else {
            self.saved.names.insert(port.to_string(), name.to_string());
        }
        self.save()
    }

    /// The rule verdict is "block" for the device on this port.
    fn blocked(&self, port: &Port) -> bool {
        let Some(d) = &port.device else { return false };
        // Device rules beat port rules; within a kind, block beats allow.
        for device_rules in [true, false] {
            let mut hits = self
                .saved
                .rules
                .iter()
                .filter(|r| matches!(r.matcher, Matcher::Device { .. }) == device_rules)
                .filter(|r| matches(r, &port.id, d))
                .peekable();
            if hits.peek().is_some() {
                return hits.any(|r| !r.allow);
            }
        }
        self.saved.block_unknown
    }

    fn enforce(&mut self) {
        let ids: Vec<String> = self.hw.all_ports().iter().map(|p| p.id.clone()).collect();
        for id in ids {
            let Some(port) = self.hw.port(&id).cloned() else { continue };
            let Some(device) = port.device.clone() else { continue };
            let block = !self.saved.paused && self.blocked(&port);
            let ours =
                self.saved.changes.iter().any(
                    |c| matches!(c, Change::Deauthorized { port, by_rule: true } if *port == id),
                );
            if block && device.authorized {
                if let Some(lock) = safety::lock(&self.hw, &port) {
                    if !self.skipped.contains(&id) {
                        self.skipped.push(id.clone());
                        let msg = format!("rule not applied to {}: {lock}", device.label());
                        self.log(EventKind::Error, &id, msg);
                    }
                    continue;
                }
                let change = Change::Deauthorized { port: id.clone(), by_rule: true };
                match self
                    .change(change, Op::Authorize { device: device.sys.clone(), authorize: false })
                {
                    Ok(()) => {
                        let msg = format!("blocked {}", device.label());
                        self.log(EventKind::Blocked, &id, msg);
                    }
                    Err(e) => self.log(EventKind::Error, &id, format!("could not block: {e}")),
                }
            } else if !block && ours {
                let change = Change::Deauthorized { port: id.clone(), by_rule: true };
                self.undo(&change);
            } else {
                continue;
            }
            // Later ports must be judged against the new state.
            if let Ok(hw) = self.backend.scan() {
                self.hw = hw;
            }
        }
    }

    /// Returns the pending id when the rule blocks something attached now.
    pub fn add_rule(
        &mut self,
        allow: bool,
        mut matcher: Matcher,
        owner: u32,
        now: u64,
    ) -> Result<Option<u64>, String> {
        self.refresh()?;
        let hex4 = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let label = match &mut matcher {
            Matcher::Device { vendor_id, product_id, serial } => {
                vendor_id.make_ascii_lowercase();
                product_id.make_ascii_lowercase();
                if !hex4(vendor_id) || !hex4(product_id) {
                    return Err("vendor and product ids are four hex digits".into());
                }
                if serial.len() > 128 || serial.chars().any(char::is_control) {
                    return Err("invalid serial".into());
                }
                self.hw
                    .all_ports()
                    .iter()
                    .filter_map(|p| p.device.as_ref())
                    .find(|d| d.vendor_id == *vendor_id && d.product_id == *product_id)
                    .map(Device::label)
                    .unwrap_or_else(|| format!("{vendor_id}:{product_id}"))
            }
            Matcher::Port { port } => {
                if self.hw.port(port).is_none() {
                    return Err("unknown port".into());
                }
                self.port_label(port)
            }
        };
        if self.saved.rules.len() >= 200 {
            return Err("too many rules".into());
        }
        if self.saved.rules.iter().any(|r| r.matcher == matcher && r.allow == allow) {
            return Err("this rule already exists".into());
        }
        // The new rule replaces its opposite.
        self.saved.rules.retain(|r| r.matcher != matcher);
        self.saved.next_rule += 1;
        let id = self.saved.next_rule;
        let rule = Rule { id, allow, matcher, label: label.clone() };
        let affects = !allow
            && !self.saved.paused
            && self.hw.all_ports().iter().any(|p| {
                p.device.as_ref().is_some_and(|d| d.authorized && matches(&rule, &p.id, d))
                    && safety::lock(&self.hw, p).is_none()
            });
        self.saved.rules.push(rule);
        if affects {
            self.saved.unconfirmed.push(id);
        }
        self.save()?;
        self.enforce();
        let description = format!("{} {label}", if allow { "allow" } else { "block" });
        self.log(EventKind::Action, "", format!("rule added: {description}"));
        Ok(affects.then(|| self.add_pending(owner, None, description, now, Undo::Rule(id))))
    }

    pub fn remove_rule(&mut self, id: u64) -> Result<(), String> {
        let before = self.saved.rules.len();
        self.saved.rules.retain(|r| r.id != id);
        if self.saved.rules.len() == before {
            return Err("no such rule".into());
        }
        self.save()?;
        self.refresh()?;
        self.enforce();
        Ok(())
    }

    /// Turning it on first allows everything attached right now.
    pub fn set_block_unknown(&mut self, on: bool) -> Result<(), String> {
        self.refresh()?;
        if on && !self.saved.block_unknown {
            let attached: Vec<(Matcher, String)> = self
                .hw
                .all_ports()
                .iter()
                .filter(|p| p.device.is_some() && !self.blocked(p))
                .filter_map(|p| p.device.as_ref())
                .filter(|d| d.authorized)
                .map(|d| {
                    let matcher = Matcher::Device {
                        vendor_id: d.vendor_id.clone(),
                        product_id: d.product_id.clone(),
                        serial: d.serial.clone(),
                    };
                    (matcher, d.label())
                })
                .collect();
            for (matcher, label) in attached {
                if !self.saved.rules.iter().any(|r| r.matcher == matcher) {
                    self.saved.next_rule += 1;
                    let id = self.saved.next_rule;
                    self.saved.rules.push(Rule { id, allow: true, matcher, label });
                }
            }
        }
        self.saved.block_unknown = on;
        self.save()?;
        self.enforce();
        let state = if on { "on" } else { "off" };
        self.log(EventKind::Action, "", format!("block unknown devices: {state}"));
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), String> {
        self.saved.paused = false;
        self.save()?;
        self.refresh()?;
        self.enforce();
        self.log(EventKind::Action, "", "rules resumed");
        Ok(())
    }
}

/// Re-enable every port, device and interface. Needs no saved state, so the
/// recovery command works even when the daemon cannot start.
pub fn recover_hardware(backend: &mut dyn Backend) -> Vec<String> {
    let mut errors = Vec::new();
    let scan = |b: &mut dyn Backend, errors: &mut Vec<String>| {
        b.scan().map_err(|e| errors.push(e)).unwrap_or_default()
    };
    let hw = scan(backend, &mut errors);
    for port in hw.all_ports() {
        for half in port.halves.iter().filter(|h| h.disabled) {
            let op = Op::PortDisable { port: half.name.clone(), disable: false };
            errors.extend(backend.apply(&op).err());
        }
    }
    let hw = scan(backend, &mut errors);
    for d in hw.all_ports().iter().filter_map(|p| p.device.as_ref()) {
        if !d.authorized {
            let op = Op::Authorize { device: d.sys.clone(), authorize: true };
            errors.extend(backend.apply(&op).err());
        }
    }
    let hw = scan(backend, &mut errors);
    for d in hw.all_ports().iter().filter_map(|p| p.device.as_ref()) {
        for i in d.interfaces.iter().filter(|i| i.driver.is_none()) {
            // Many interfaces have no driver at all; that is not an error.
            let _ = backend.apply(&Op::Probe { interface: i.sys.clone() });
        }
    }
    errors
}
