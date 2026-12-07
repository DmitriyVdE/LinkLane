use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    /// A profile of the browser `name` (`profiles::Profile::id`): this entry
    /// opens links in that profile. `None`: the browser itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub hotkey: Option<String>,
    pub is_installed: bool,
    #[serde(default)]
    pub is_hidden: bool,
}

impl AppEntry {
    pub fn new(name: String, profile: Option<String>) -> AppEntry {
        AppEntry { name, profile, hotkey: None, is_installed: true, is_hidden: false }
    }

    /// Whether this is the entry for the browser `name` (in `profile`).
    pub fn is(&self, name: &str, profile: Option<&str>) -> bool {
        self.name == name && self.profile.as_deref() == profile
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub apps: Vec<AppEntry>,
    pub picker_height: u32,
    pub is_setup: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            apps: Vec::new(),
            picker_height: 300,
            is_setup: false,
        }
    }
}

fn settings_path() -> PathBuf {
    let config_dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    let app_dir = config_dir.join("com.eliostruyf.linklane");
    fs::create_dir_all(&app_dir).ok();
    app_dir.join("settings.json")
}

pub fn load_settings() -> Settings {
    let path = settings_path();
    match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(settings: &Settings) {
    let path = settings_path();
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        fs::write(path, json).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_load_and_plain_entries_stay_as_they_were() {
        let old = r#"{"apps":[{"name":"Safari","hotkey":"s","is_installed":true}],"picker_height":300,"is_setup":true}"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert!(settings.apps[0].is("Safari", None));
        // A plain entry is written without `profile`, so an older LinkLane reads it as before.
        assert!(!serde_json::to_string(&settings).unwrap().contains("profile"));
    }

    #[test]
    fn a_profile_entry_is_its_own_entry() {
        let entry = AppEntry::new("Google Chrome".into(), Some("Profile 2".into()));
        assert!(entry.is("Google Chrome", Some("Profile 2")));
        assert!(!entry.is("Google Chrome", None));
        assert!(serde_json::to_string(&entry).unwrap().contains(r#""profile":"Profile 2""#));
    }
}
