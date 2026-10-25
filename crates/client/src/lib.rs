//! D-Bus client shared by the CLI and the UI.

use portdeck_core::model::{Event, Snapshot};
use zbus::blocking::Connection;
use zbus::proxy;

pub const NAME: &str = "org.portdeck.PortDeck1";
pub const PATH: &str = "/org/portdeck/PortDeck1";

#[proxy(
    interface = "org.portdeck.PortDeck1",
    default_service = "org.portdeck.PortDeck1",
    default_path = "/org/portdeck/PortDeck1",
    gen_async = false,
    blocking_name = "PortDeckProxy"
)]
pub trait PortDeck {
    /// JSON `Snapshot`.
    fn get_state(&self) -> zbus::Result<String>;
    /// JSON array of `Event`, oldest first.
    fn get_history(&self) -> zbus::Result<String>;
    /// `interface` is -1 for all. Returns a pending id, or 0.
    #[zbus(allow_interactive_auth)]
    fn perform(&self, port: &str, action: &str, interface: i32) -> zbus::Result<u64>;
    fn confirm(&self, id: u64) -> zbus::Result<()>;
    fn revert(&self, id: u64) -> zbus::Result<()>;
    #[zbus(allow_interactive_auth)]
    fn set_name(&self, port: &str, name: &str) -> zbus::Result<()>;
    /// A non-empty `port` makes a port rule; otherwise a device rule.
    #[zbus(allow_interactive_auth)]
    fn add_rule(
        &self,
        allow: bool,
        vendor_id: &str,
        product_id: &str,
        serial: &str,
        port: &str,
    ) -> zbus::Result<u64>;
    #[zbus(allow_interactive_auth)]
    fn remove_rule(&self, id: u64) -> zbus::Result<()>;
    #[zbus(allow_interactive_auth)]
    fn set_block_unknown(&self, on: bool) -> zbus::Result<()>;
    #[zbus(allow_interactive_auth)]
    fn resume_rules(&self) -> zbus::Result<()>;
    #[zbus(allow_interactive_auth)]
    fn recover(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn state_changed(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn event_logged(&self, event: String) -> zbus::Result<()>;
}

/// `PORTDECK_BUS=session` selects a development daemon.
pub fn connect() -> Result<PortDeckProxy<'static>, String> {
    let connection = if std::env::var("PORTDECK_BUS").as_deref() == Ok("session") {
        Connection::session()
    } else {
        Connection::system()
    };
    connection.and_then(|c| PortDeckProxy::new(&c)).map_err(|e| format!("cannot reach D-Bus: {e}"))
}

pub fn message(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(name, detail, _) => {
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" {
                "the PortDeck daemon is not running".into()
            } else {
                detail.unwrap_or_else(|| name.to_string())
            }
        }
        other => other.to_string(),
    }
}

pub fn state(proxy: &PortDeckProxy) -> Result<Snapshot, String> {
    let json = proxy.get_state().map_err(message)?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

pub fn history(proxy: &PortDeckProxy) -> Result<Vec<Event>, String> {
    let json = proxy.get_history().map_err(message)?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}
