//! `portdeck`: command line client of the PortDeck daemon.

use std::io::{BufRead, IsTerminal, Write};

use clap::{Parser, Subcommand};
use portdeck_client::{connect, history, message, state, PortDeckProxy};
use portdeck_core::engine::recover_hardware;
use portdeck_core::model::*;
use portdeck_core::store::Store;
use portdeck_core::sysfs::SysfsBackend;

#[derive(Parser)]
#[command(version, about = "Inspect and control USB ports")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the port tree.
    List {
        #[arg(long)]
        json: bool,
        /// Include unused and empty internal ports.
        #[arg(long)]
        all: bool,
    },
    /// Show one port with every control and why some are unavailable.
    Show { port: String },
    /// Run a control on a port.
    Do {
        /// Port id or custom name.
        port: String,
        /// disable, enable, power-off, power-on, power-cycle, deauthorize,
        /// authorize, reset, unbind, bind, autosuspend-allow,
        /// autosuspend-block, eject
        action: String,
        /// Interface number, for unbind and bind.
        #[arg(long)]
        interface: Option<u8>,
    },
    /// Keep a pending action.
    Confirm { id: u64 },
    /// Undo a pending action now.
    Revert { id: u64 },
    /// Name a port; an empty name removes it.
    Name { port: String, name: String },
    #[command(subcommand)]
    Rules(Rules),
    /// Show the event history.
    History,
    /// Print events as they happen.
    Watch,
    /// Re-enable every port and device and pause rules.
    Recover {
        /// Write sysfs directly without the daemon (needs root).
        #[arg(long)]
        direct: bool,
    },
}

#[derive(Subcommand)]
enum Rules {
    List,
    /// Allow what is on a port, or the port itself with --port.
    Allow(Target),
    /// Block what is on a port, or the port itself with --port.
    Block(Target),
    Remove {
        id: u64,
    },
    /// Block devices that have no allow rule.
    BlockUnknown {
        state: OnOff,
    },
    /// Enforce rules again after `recover`.
    Resume,
}

#[derive(Clone, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(clap::Args)]
struct Target {
    /// Port id or custom name; the rule matches the device now on it.
    port_or_name: Option<String>,
    /// Match the port instead of the device.
    #[arg(long, requires = "port_or_name")]
    port: bool,
    /// Match a device by id, `vendor:product`.
    #[arg(long, conflicts_with = "port_or_name")]
    id: Option<String>,
    #[arg(long, requires = "id", default_value = "")]
    serial: String,
}

fn main() {
    if let Err(e) = run(Cli::parse().command) {
        eprintln!("portdeck: {e}");
        std::process::exit(1);
    }
}

/// Accept a port id or a unique custom name.
fn resolve(snapshot: &Snapshot, wanted: &str) -> Result<String, String> {
    if snapshot.status.contains_key(wanted) {
        return Ok(wanted.to_string());
    }
    let named: Vec<&String> = snapshot
        .status
        .iter()
        .filter(|(_, s)| s.name.as_deref() == Some(wanted))
        .map(|(id, _)| id)
        .collect();
    match named[..] {
        [id] => Ok(id.clone()),
        [] => Err(format!("no port {wanted:?}; see `portdeck list --all`")),
        _ => Err(format!("several ports are named {wanted:?}; use the id")),
    }
}

/// Device strings come from the device itself; keep them off the terminal's
/// control channel.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn describe(port: &Port, status: &PortStatus) -> String {
    let mut line = port.id.clone();
    if let Some(name) = &status.name {
        line += &format!(" \"{}\"", clean(name));
    }
    line += "  ";
    match &port.device {
        None if port.disabled => line += "[disabled]",
        None => line += "(empty)",
        Some(d) => {
            line += &clean(&d.label());
            line += &format!("  {}  {} Mb/s  max {} mA", d.class, d.speed_mbps, d.max_power_ma);
            if !d.serial.is_empty() {
                line += &format!("  serial {}", clean(&d.serial));
            }
            if !d.authorized {
                line += "  [deauthorized]";
            }
        }
    }
    if let Some(lock) = &status.lock {
        line += &format!("  [locked: {lock}]");
    }
    line
}

fn print_ports(snapshot: &Snapshot, ports: &[Port], depth: usize, all: bool) {
    for port in ports {
        let idle =
            port.device.is_none() && !port.disabled && port.connect_type != ConnectType::Hotplug;
        if idle && !all {
            continue;
        }
        let Some(status) = snapshot.status.get(&port.id) else { continue };
        println!("{}{}", "  ".repeat(depth), describe(port, status));
        if let Some(d) = &port.device {
            print_ports(snapshot, &d.ports, depth + 1, all);
        }
    }
}

fn show(snapshot: &Snapshot, id: &str) -> Result<(), String> {
    let port = snapshot.hardware.port(id).ok_or("unknown port")?;
    let status = &snapshot.status[id];
    println!("{}", describe(port, status));
    println!("kind: {:?}", port.connect_type);
    if let Some(d) = &port.device {
        println!("autosuspend: {} ({})", d.autosuspend, d.runtime_status);
        for i in &d.interfaces {
            let driver = i.driver.as_deref().unwrap_or("no driver");
            println!("interface {}: class {:02x} {driver}", i.sys, i.class);
        }
    }
    println!("controls:");
    for a in &status.actions {
        let note = a.reason.as_deref().or(a.warning.as_deref()).unwrap_or("available");
        println!("  {:<18} {note}", a.action.name().replace('_', "-"));
    }
    Ok(())
}

/// Offer to keep a pending action. Silence lets the daemon revert it.
fn await_confirm(proxy: &PortDeckProxy, id: u64) -> Result<(), String> {
    if id == 0 {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        println!("Pending: reverts in 15 s unless you run `portdeck confirm {id}`.");
        return Ok(());
    }
    print!("Keep this change? It reverts in 15 s. [y/N] ");
    std::io::stdout().flush().ok();
    let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    let ready = unsafe { libc::poll(&mut fd, 1, 15_000) } > 0;
    let mut answer = String::new();
    if ready {
        std::io::stdin().lock().read_line(&mut answer).map_err(|e| e.to_string())?;
    }
    if answer.trim().eq_ignore_ascii_case("y") {
        proxy.confirm(id).map_err(message)?;
        println!("Kept.");
    } else {
        // Already reverted by the daemon if this fails.
        let _ = proxy.revert(id);
        println!("\nReverted.");
    }
    Ok(())
}

fn recover(direct: bool) -> Result<(), String> {
    // SAFETY: no arguments, cannot fail.
    let root = unsafe { libc::geteuid() } == 0;
    if !direct {
        match connect().and_then(|p| p.recover().map_err(message)) {
            Ok(()) => {
                println!("Everything re-enabled. Rules are paused: `portdeck rules resume`.");
                return Ok(());
            }
            Err(e) if !root => {
                return Err(format!("{e}\nTry: sudo portdeck recover --direct"));
            }
            Err(e) => eprintln!("daemon unavailable ({e}); writing sysfs directly"),
        }
    }
    if !root {
        return Err("direct recovery needs root".into());
    }
    let store = Store(Some("/var/lib/portdeck".into()));
    let mut saved = store.load_state();
    saved.paused = true;
    saved.changes.clear();
    if let Err(e) = store.save_state(&saved) {
        eprintln!("portdeck: {e}");
    }
    let errors = recover_hardware(&mut SysfsBackend::new());
    if errors.is_empty() {
        println!("Everything re-enabled. Rules are paused.");
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn print_event(e: &Event) {
    // UTC time of day; `--json` consumers get the full timestamp.
    let s = e.time % 86_400;
    println!("{:02}:{:02}:{:02}Z  {}", s / 3600, s / 60 % 60, s % 60, clean(&e.message));
}

fn run(command: Command) -> Result<(), String> {
    if let Command::Recover { direct } = command {
        return recover(direct);
    }
    let proxy = connect()?;
    match command {
        Command::List { json, all } => {
            let s = state(&proxy)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?);
                return Ok(());
            }
            println!("Ports:");
            print_ports(&s, &s.hardware.ports, 1, all);
            println!("Always locked:");
            println!("  USB root hubs");
            for i in s.hardware.inputs.iter().filter(|i| i.builtin) {
                println!("  {}", clean(&i.name));
            }
            if s.paused {
                println!("Rules are paused: `portdeck rules resume`.");
            }
            for p in &s.pending {
                println!("Pending {}: {} ({} s left)", p.id, p.description, p.seconds_left);
            }
        }
        Command::Show { port } => {
            let s = state(&proxy)?;
            show(&s, &resolve(&s, &port)?)?;
        }
        Command::Do { port, action, interface } => {
            let s = state(&proxy)?;
            let id = resolve(&s, &port)?;
            let action = action.replace('-', "_");
            let warning = s.status[&id]
                .actions
                .iter()
                .find(|a| a.action.name() == action)
                .and_then(|a| a.warning.clone());
            if let Some(w) = warning {
                println!("Warning: {w}");
            }
            let pending =
                proxy.perform(&id, &action, interface.map_or(-1, i32::from)).map_err(message)?;
            println!("Done.");
            await_confirm(&proxy, pending)?;
        }
        Command::Confirm { id } => proxy.confirm(id).map_err(message)?,
        Command::Revert { id } => proxy.revert(id).map_err(message)?,
        Command::Name { port, name } => {
            let id = resolve(&state(&proxy)?, &port)?;
            proxy.set_name(&id, &name).map_err(message)?;
        }
        Command::Rules(rules) => match rules {
            Rules::List => {
                let s = state(&proxy)?;
                println!(
                    "block unknown: {}{}",
                    if s.block_unknown { "on" } else { "off" },
                    if s.paused { "  (rules paused)" } else { "" }
                );
                for r in s.rules {
                    let kind = match r.matcher {
                        Matcher::Port { .. } => "port",
                        Matcher::Device { .. } => "device",
                    };
                    let verb = if r.allow { "allow" } else { "block" };
                    println!("{:>4}  {verb} {kind}  {}", r.id, clean(&r.label));
                }
            }
            Rules::Allow(t) => add_rule(&proxy, true, t)?,
            Rules::Block(t) => add_rule(&proxy, false, t)?,
            Rules::Remove { id } => proxy.remove_rule(id).map_err(message)?,
            Rules::BlockUnknown { state } => {
                proxy.set_block_unknown(matches!(state, OnOff::On)).map_err(message)?
            }
            Rules::Resume => proxy.resume_rules().map_err(message)?,
        },
        Command::History => history(&proxy)?.iter().for_each(print_event),
        Command::Watch => {
            for signal in proxy.receive_event_logged().map_err(message)? {
                let args = signal.args().map_err(message)?;
                if let Ok(event) = serde_json::from_str(&args.event) {
                    print_event(&event);
                }
            }
        }
        Command::Recover { .. } => unreachable!("handled above"),
    }
    Ok(())
}

fn add_rule(proxy: &PortDeckProxy, allow: bool, t: Target) -> Result<(), String> {
    let pending = if let Some(id) = &t.id {
        let (vendor, product) = id.split_once(':').ok_or("--id is vendor:product")?;
        proxy.add_rule(allow, vendor, product, &t.serial, "")
    } else {
        let s = state(proxy)?;
        let wanted = t.port_or_name.as_deref().ok_or("give a port or --id vendor:product")?;
        let id = resolve(&s, wanted)?;
        if t.port {
            proxy.add_rule(allow, "", "", "", &id)
        } else {
            let d = s
                .hardware
                .port(&id)
                .and_then(|p| p.device.as_ref())
                .ok_or("no device on this port")?;
            proxy.add_rule(allow, &d.vendor_id, &d.product_id, &d.serial, "")
        }
    }
    .map_err(message)?;
    println!("Rule added.");
    await_confirm(proxy, pending)
}
