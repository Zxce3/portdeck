//! The D-Bus interface. Every input is validated by the engine against the
//! hardware it has enumerated; nothing from a client becomes a path.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use portdeck_core::engine::Engine;
use portdeck_core::model::{Action, Matcher};
use zbus::message::{Flags, Header};
use zbus::zvariant::Value;
use zbus::{fdo, interface, Connection};

#[derive(Clone)]
pub struct Shared {
    engine: Arc<Mutex<Engine>>,
    /// Set after a method changed something, so signals get emitted.
    pub dirty: Arc<AtomicBool>,
    start: Instant,
}

impl Shared {
    pub fn new(engine: Engine) -> Self {
        Shared {
            engine: Arc::new(Mutex::new(engine)),
            dirty: Arc::default(),
            start: Instant::now(),
        }
    }

    pub fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn engine(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Service {
    pub shared: Shared,
    /// False only for a development daemon on the session bus.
    pub polkit: bool,
}

const CONTROL: &str = "org.portdeck.control";
const CONFIGURE: &str = "org.portdeck.configure";
const RECOVER: &str = "org.portdeck.recover";

fn fail(e: impl Into<String>) -> fdo::Error {
    fdo::Error::Failed(e.into())
}

fn sender(header: &Header<'_>) -> fdo::Result<String> {
    header.sender().map(|s| s.to_string()).ok_or_else(|| fail("no sender"))
}

async fn uid(connection: &Connection, header: &Header<'_>) -> fdo::Result<u32> {
    let name = zbus::names::BusName::try_from(sender(header)?).map_err(|e| fail(e.to_string()))?;
    fdo::DBusProxy::new(connection).await?.get_connection_unix_user(name).await
}

impl Service {
    async fn authorize(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        action: &str,
    ) -> fdo::Result<()> {
        if !self.polkit {
            return Ok(());
        }
        let name = sender(header)?;
        let subject = ("system-bus-name", HashMap::from([("name", Value::from(name.as_str()))]));
        let details: HashMap<&str, &str> = HashMap::new();
        // Flag 1 lets polkit show a dialog, only if the caller asked for that.
        let interactive = u32::from(header.primary().flags().contains(Flags::AllowInteractiveAuth));
        let reply = connection
            .call_method(
                Some("org.freedesktop.PolicyKit1"),
                "/org/freedesktop/PolicyKit1/Authority",
                Some("org.freedesktop.PolicyKit1.Authority"),
                "CheckAuthorization",
                &(subject, action, details, interactive, ""),
            )
            .await?;
        let (authorized, _, _): (bool, bool, HashMap<String, String>) =
            reply.body().deserialize()?;
        authorized.then_some(()).ok_or_else(|| fdo::Error::AccessDenied("not authorized".into()))
    }

    fn done<T>(&self, result: Result<T, String>) -> fdo::Result<T> {
        self.shared.dirty.store(true, Ordering::SeqCst);
        result.map_err(fail)
    }
}

#[interface(name = "org.portdeck.PortDeck1")]
impl Service {
    fn get_state(&self) -> fdo::Result<String> {
        let snapshot = self.shared.engine().snapshot(self.shared.now());
        serde_json::to_string(&snapshot).map_err(|e| fail(e.to_string()))
    }

    fn get_history(&self) -> fdo::Result<String> {
        serde_json::to_string(self.shared.engine().history()).map_err(|e| fail(e.to_string()))
    }

    async fn perform(
        &self,
        port: String,
        action: String,
        interface: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<u64> {
        let invalid = |m: &str| fdo::Error::InvalidArgs(m.into());
        let action = Action::parse(&action).ok_or_else(|| invalid("unknown action"))?;
        let interface = match interface {
            -1 => None,
            n => Some(u8::try_from(n).map_err(|_| invalid("bad interface number"))?),
        };
        if port.len() > 128 {
            return Err(invalid("unknown port"));
        }
        self.authorize(connection, &header, CONTROL).await?;
        let owner = uid(connection, &header).await?;
        let now = self.shared.now();
        let result = self.shared.engine().perform(&port, action, interface, owner, now);
        self.done(result.map(|id| id.unwrap_or(0)))
    }

    /// No polkit: only the user who started the action (or root) may do this.
    async fn confirm(
        &self,
        id: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let owner = uid(connection, &header).await?;
        let now = self.shared.now();
        let result = self.shared.engine().confirm(id, owner, now);
        self.done(result)
    }

    async fn revert(
        &self,
        id: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let owner = uid(connection, &header).await?;
        let result = self.shared.engine().revert(id, owner);
        self.done(result)
    }

    async fn set_name(
        &self,
        port: String,
        name: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.authorize(connection, &header, CONFIGURE).await?;
        let result = self.shared.engine().set_name(&port, &name);
        self.done(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn add_rule(
        &self,
        allow: bool,
        vendor_id: String,
        product_id: String,
        serial: String,
        port: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<u64> {
        self.authorize(connection, &header, CONFIGURE).await?;
        let owner = uid(connection, &header).await?;
        let matcher = if port.is_empty() {
            Matcher::Device { vendor_id, product_id, serial }
        } else {
            Matcher::Port { port }
        };
        let now = self.shared.now();
        let result = self.shared.engine().add_rule(allow, matcher, owner, now);
        self.done(result.map(|id| id.unwrap_or(0)))
    }

    async fn remove_rule(
        &self,
        id: u64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.authorize(connection, &header, CONFIGURE).await?;
        let result = self.shared.engine().remove_rule(id);
        self.done(result)
    }

    async fn set_block_unknown(
        &self,
        on: bool,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.authorize(connection, &header, CONFIGURE).await?;
        let result = self.shared.engine().set_block_unknown(on);
        self.done(result)
    }

    async fn resume_rules(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.authorize(connection, &header, CONFIGURE).await?;
        let result = self.shared.engine().resume();
        self.done(result)
    }

    async fn recover(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.authorize(connection, &header, RECOVER).await?;
        let result = self.shared.engine().recover();
        self.done(result)
    }
}
