//! Browser profiles, read from the browser's own files, so a link can open in
//! a chosen profile (Chrome "Work"). Chromium browsers list their profiles in
//! `Local State`, Firefox-based ones in `profiles.ini`. Where those files are
//! is per platform (`platform::profile_source`).

use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    /// Chrome, Edge, Brave, Vivaldi: `--profile-directory=<dir>`.
    Chromium,
    /// Firefox, Zen, LibreWolf: `-P <name>`.
    Firefox,
}

/// Where a browser keeps its profiles.
pub struct Source {
    pub family: Family,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Profile {
    /// What the launch flag takes: the profile's folder (Chromium) or name
    /// (Firefox).
    pub id: String,
    /// The name the browser shows.
    pub name: String,
}

/// The profiles of the browser `app_name`, by name. Empty for a browser
/// without (known) profiles.
pub fn list(app_name: &str) -> Vec<Profile> {
    let Some(source) = crate::platform::profile_source(app_name) else {
        return Vec::new();
    };
    let read = |file: &str| std::fs::read_to_string(source.dir.join(file)).unwrap_or_default();
    match source.family {
        Family::Chromium => chromium(&read("Local State")),
        Family::Firefox => firefox(&read("profiles.ini")),
    }
}

/// The arguments that open a link in profile `id`, to go before the URL.
/// `private`: Firefox then gets its private-window flag instead of a tab.
pub fn launch_args(app_name: &str, id: &str, private: bool) -> Vec<String> {
    match crate::platform::profile_source(app_name).map(|s| s.family) {
        Some(Family::Chromium) => vec![format!("--profile-directory={id}")],
        Some(Family::Firefox) if private => vec!["-P".into(), id.into()],
        Some(Family::Firefox) => vec!["-P".into(), id.into(), "-new-tab".into()],
        None => Vec::new(),
    }
}

/// Profiles in a Chromium `Local State` file (`profile.info_cache`: folder →
/// details).
pub fn chromium(local_state: &str) -> Vec<Profile> {
    let Ok(state) = serde_json::from_str::<serde_json::Value>(local_state) else {
        return Vec::new();
    };
    let Some(cache) = state.pointer("/profile/info_cache").and_then(|c| c.as_object()) else {
        return Vec::new();
    };
    let profiles = cache
        .iter()
        .map(|(dir, info)| {
            let name = info.get("name").and_then(|n| n.as_str()).filter(|n| !n.trim().is_empty());
            Profile { id: dir.clone(), name: name.unwrap_or(dir).trim().to_string() }
        })
        .collect();
    sorted(profiles)
}

/// Profiles in a Firefox `profiles.ini` (`[ProfileN]` sections with `Name=`).
pub fn firefox(profiles_ini: &str) -> Vec<Profile> {
    let mut profiles = Vec::new();
    let mut in_profile = false;
    for line in profiles_ini.lines().map(str::trim) {
        if line.starts_with('[') {
            in_profile = line.starts_with("[Profile");
        } else if let Some(name) = line.strip_prefix("Name=").filter(|_| in_profile) {
            if !name.is_empty() && !profiles.iter().any(|p: &Profile| p.id == name) {
                profiles.push(Profile { id: name.to_string(), name: name.to_string() });
            }
        }
    }
    sorted(profiles)
}

fn sorted(mut profiles: Vec<Profile>) -> Vec<Profile> {
    profiles.sort_by_key(|p| p.name.to_lowercase());
    profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_chromium_profiles_by_name() {
        let state = r#"{"profile": {"info_cache": {
            "Default": {"name": "Personal"},
            "Profile 3": {"name": "Work"},
            "Profile 7": {"name": " "}
        }, "last_used": "Profile 3"}}"#;
        assert_eq!(
            chromium(state),
            [
                Profile { id: "Default".into(), name: "Personal".into() },
                Profile { id: "Profile 7".into(), name: "Profile 7".into() },
                Profile { id: "Profile 3".into(), name: "Work".into() },
            ]
        );
    }

    #[test]
    fn a_damaged_local_state_has_no_profiles() {
        assert!(chromium("").is_empty());
        assert!(chromium("{not json").is_empty());
        assert!(chromium(r#"{"profile": {}}"#).is_empty());
    }

    #[test]
    fn reads_firefox_profiles() {
        let ini = "[Install4F96D1932A9F858E]\nDefault=Profiles/abc.default-release\n\n\
                   [Profile1]\nName=default\nIsRelative=1\nPath=Profiles/x.default\nDefault=1\n\n\
                   [Profile0]\nName=Work stuff\nIsRelative=1\nPath=Profiles/y.work\n\n\
                   [General]\nStartWithLastProfile=1\nVersion=2\n";
        let names: Vec<_> = firefox(ini).into_iter().map(|p| p.id).collect();
        assert_eq!(names, ["default", "Work stuff"]);
    }
}
