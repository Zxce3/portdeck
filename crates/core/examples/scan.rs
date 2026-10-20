//! Read-only dump of the real USB tree: `cargo run -p portdeck-core --example scan`.
use portdeck_core::backend::Backend;

fn main() -> Result<(), String> {
    let hw = portdeck_core::sysfs::SysfsBackend::new().scan()?;
    println!("{}", serde_json::to_string_pretty(&hw).map_err(|e| e.to_string())?);
    Ok(())
}
