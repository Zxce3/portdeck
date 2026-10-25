//! `portdeck-daemon`: the only privileged part of PortDeck.

mod service;

use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::Parser;
use portdeck_client::{NAME, PATH};
use portdeck_core::backend::Backend;
use portdeck_core::engine::Engine;
use portdeck_core::store::Store;
use portdeck_core::{mock, sysfs::SysfsBackend};
use zbus::blocking::{connection, Connection};

use service::{Service, Shared};

#[derive(Parser)]
#[command(version, about = "PortDeck USB control daemon")]
struct Args {
    /// Undo PortDeck's hardware changes and exit.
    #[arg(long)]
    restore: bool,
    /// Development: use the session bus, without polkit.
    #[arg(long)]
    session: bool,
    /// Development: simulated hardware, nothing real is touched.
    #[arg(long, requires = "session")]
    mock: bool,
    #[arg(long, default_value = "/var/lib/portdeck")]
    state_dir: PathBuf,
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() {
    if let Err(e) = run(Args::parse()) {
        eprintln!("portdeck-daemon: {e}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<(), String> {
    let (backend, store): (Box<dyn Backend>, Store) = if args.mock {
        (Box::new(mock::demo()), Store::default())
    } else {
        (Box::new(SysfsBackend::new()), Store(Some(args.state_dir.clone())))
    };
    if args.restore {
        Engine::open(backend, store)?.restore();
        return Ok(());
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        let handler = stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
    // Claim the bus name before touching hardware: only one daemon may act.
    let builder =
        if args.session { connection::Builder::session() } else { connection::Builder::system() };
    let connection = builder
        .and_then(|b| b.name(NAME))
        .and_then(|b| b.build())
        .map_err(|e| format!("cannot own {NAME}: {e}"))?;
    let shared = Shared::new(Engine::new(backend, store)?);
    let service = Service { shared: shared.clone(), polkit: !args.session };
    connection.object_server().at(PATH, service).map_err(|e| e.to_string())?;

    watch(&shared, &connection);

    shared.engine().restore();
    Ok(())
}

fn emit<B: serde::Serialize + zbus::zvariant::DynamicType>(c: &Connection, signal: &str, body: &B) {
    if let Err(e) = c.emit_signal(None::<&str>, PATH, NAME, signal, body) {
        eprintln!("portdeck-daemon: cannot emit {signal}: {e}");
    }
}

fn monitor() -> std::io::Result<udev::MonitorSocket> {
    udev::MonitorBuilder::new()?
        .match_subsystem("usb")?
        .match_subsystem("input")?
        .match_subsystem("block")?
        .match_subsystem("net")?
        .listen()
}

/// Until a stop signal: react to udev, run auto-reverts, publish signals.
fn watch(shared: &Shared, connection: &Connection) {
    let socket = monitor().map_err(|e| eprintln!("portdeck-daemon: no udev events: {e}")).ok();
    let mut last_scan = shared.now();
    let mut pending = 0;
    while !STOP.load(Ordering::SeqCst) {
        let mut fd = libc::pollfd {
            fd: socket.as_ref().map_or(-1, |s| s.as_raw_fd()),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut fd, 1, 250) };
        let mut hotplug = false;
        if let Some(s) = &socket {
            hotplug = s.iter().count() > 0;
        }
        let now = shared.now();
        let (changed, events) = {
            let mut engine = shared.engine();
            let mut changed = engine.tick(now);
            // Mounts and the default route change without udev events.
            if hotplug || now.saturating_sub(last_scan) >= 2_000 {
                last_scan = now;
                match engine.refresh() {
                    Ok(c) => changed |= c,
                    Err(e) => eprintln!("portdeck-daemon: scan failed: {e}"),
                }
            }
            let count = engine.snapshot(now).pending.len();
            changed |= count != pending;
            pending = count;
            (changed, engine.take_events())
        };
        for event in &events {
            if let Ok(json) = serde_json::to_string(event) {
                emit(connection, "EventLogged", &json);
            }
        }
        if shared.dirty.swap(false, Ordering::SeqCst) || changed || !events.is_empty() {
            emit(connection, "StateChanged", &());
        }
    }
}
