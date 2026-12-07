use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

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
    load_from(&settings_path())
}

pub fn save_settings(settings: &Settings) {
    save_to(&settings_path(), settings);
}

/// The settings in `path`, or the defaults. A file that can't be parsed is
/// kept as `settings.json.bad` instead of being overwritten by the next save,
/// and a read that fails for a moment (Windows: another program has the file
/// open) is tried again.
fn load_from(path: &Path) -> Settings {
    let mut tries = 0;
    let content = loop {
        match fs::read_to_string(path) {
            Ok(content) => break content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) if tries >= 3 => {
                log::warn!("settings: can't read {}: {e}", path.display());
                return Settings::default();
            }
            Err(_) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    };
    match serde_json::from_str(&content) {
        Ok(settings) => settings,
        Err(e) => {
            let aside = path.with_extension("json.bad");
            log::warn!("settings: {} is damaged ({e}), keeping it as {}", path.display(), aside.display());
            fs::rename(path, &aside).ok();
            Settings::default()
        }
    }
}

/// Writes a temporary file next to `path` and renames it over `path`, so a
/// reader (another LinkLane starting, say) never sees a half-written file.
fn save_to(path: &Path, settings: &Settings) {
    let Ok(json) = serde_json::to_string_pretty(settings) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(e) = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, path)) {
        log::warn!("settings: can't save {}: {e}", path.display());
        fs::remove_file(&tmp).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linklane-settings-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_file_gives_the_defaults_and_writes_nothing() {
        let dir = temp_dir("missing");
        let path = dir.join("settings.json");
        assert!(load_from(&path).apps.is_empty());
        assert!(!path.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_damaged_file_is_kept_aside_not_overwritten() {
        let dir = temp_dir("damaged");
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"apps":[{"name":"Saf"#).unwrap();
        assert!(load_from(&path).apps.is_empty());
        // The next save doesn't lose what was there.
        save_to(&path, &Settings::default());
        assert_eq!(fs::read_to_string(dir.join("settings.json.bad")).unwrap(), r#"{"apps":[{"name":"Saf"#);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn saves_and_loads_without_leaving_a_temporary_file() {
        let dir = temp_dir("save");
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        settings.apps.push(AppEntry::new("Safari".into(), None));
        save_to(&path, &settings);
        save_to(&path, &settings);
        assert!(load_from(&path).apps[0].is("Safari", None));
        assert!(!dir.join("settings.json.tmp").exists());
        fs::remove_dir_all(&dir).ok();
    }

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
