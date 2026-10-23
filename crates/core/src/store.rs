//! What the daemon remembers across restarts.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::model::{Event, Rule};

/// A change PortDeck made to the hardware and has to be able to undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    PortDisabled { port: String, halves: Vec<String> },
    Deauthorized { port: String, by_rule: bool },
    Unbound { port: String, interface: String },
    Autosuspend { port: String, was_auto: bool },
}

impl Change {
    pub fn port(&self) -> &str {
        match self {
            Change::PortDisabled { port, .. }
            | Change::Deauthorized { port, .. }
            | Change::Unbound { port, .. }
            | Change::Autosuspend { port, .. } => port,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub names: BTreeMap<String, String>,
    pub rules: Vec<Rule>,
    pub next_rule: u64,
    pub block_unknown: bool,
    pub paused: bool,
    /// Rules still inside their auto-revert window.
    pub unconfirmed: Vec<u64>,
    pub changes: Vec<Change>,
}

/// JSON files in one directory. `None` keeps everything in memory.
#[derive(Clone, Default)]
pub struct Store(pub Option<PathBuf>);

impl Store {
    fn load<T: DeserializeOwned + Default>(&self, file: &str) -> Result<T, String> {
        let Some(dir) = &self.0 else { return Ok(T::default()) };
        match fs::read(dir.join(file)) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{file}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(format!("{file}: {e}")),
        }
    }

    fn save<T: Serialize>(&self, file: &str, value: &T) -> Result<(), String> {
        let Some(dir) = &self.0 else { return Ok(()) };
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let tmp = dir.join(format!("{file}.tmp"));
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&serde_json::to_vec_pretty(value)?)?;
            f.sync_all()?;
            fs::rename(tmp, dir.join(file))
        };
        write().map_err(|e| format!("cannot save {file}: {e}"))
    }

    /// A corrupt file is moved aside so the daemon still starts.
    pub fn load_state(&self) -> Saved {
        self.load("state.json").unwrap_or_else(|e| {
            eprintln!("portdeck: {e}; starting with empty state");
            if let Some(dir) = &self.0 {
                let _ = fs::rename(dir.join("state.json"), dir.join("state.json.corrupt"));
            }
            Saved::default()
        })
    }

    pub fn save_state(&self, s: &Saved) -> Result<(), String> {
        self.save("state.json", s)
    }

    pub fn load_history(&self) -> Vec<Event> {
        self.load("history.json").unwrap_or_default()
    }

    pub fn save_history(&self, h: &[Event]) -> Result<(), String> {
        self.save("history.json", &h)
    }
}
