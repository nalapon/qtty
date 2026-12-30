//! What qtty remembers between runs: `settings.json` next to `connections.json`. Today only the
//! theme, which `:theme` sets.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

fn path() -> std::path::PathBuf {
    super::profiles::config_dir().join("settings.json")
}

/// The saved settings; anything missing or unreadable is the default.
pub fn load() -> Settings {
    std::fs::read_to_string(path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Writes the settings on a thread of its own, never on the UI thread.
pub fn save(settings: Settings) {
    std::thread::spawn(move || {
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(&settings) {
            let _ = std::fs::write(path, text);
        }
    });
}
