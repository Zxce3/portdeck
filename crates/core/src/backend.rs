//! The only door to the hardware. Tests use `MockBackend`.

use crate::model::Hardware;

/// A single hardware write. There is deliberately no "write this path" variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    PortDisable {
        port: String,
        disable: bool,
    },
    Authorize {
        device: String,
        authorize: bool,
    },
    Reset {
        bus: u32,
        devnum: u32,
    },
    Unbind {
        interface: String,
        driver: String,
    },
    /// Ask the kernel to bind its default driver.
    Probe {
        interface: String,
    },
    Autosuspend {
        device: String,
        auto: bool,
    },
    Unmount {
        mountpoint: String,
    },
    /// Detach a device from the bus (after unmounting).
    Remove {
        device: String,
    },
}

pub trait Backend: Send {
    fn scan(&mut self) -> Result<Hardware, String>;
    fn apply(&mut self, op: &Op) -> Result<(), String>;
}
