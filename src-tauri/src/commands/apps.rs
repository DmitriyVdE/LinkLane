use serde::Serialize;
use tauri::Emitter;
use tauri::State;

use crate::apps::known_apps;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct InstalledApp {
    pub name: String,
    /// The browser profile this entry opens links in, and its name.
    pub profile: Option<String>,
    pub profile_name: Option<String>,
    pub hotkey: Option<String>,
    pub icon: Option<String>,
    pub is_hidden: bool,
}

pub fn get_installed_browsers() -> Vec<String> {
    let known = known_apps();
    let installed = crate::platform::installed_app_names();
    if crate::platform::lists_only_browsers() {
        return installed;
    }
    installed
        .into_iter()
        .filter(|name| known.contains_key(name.as_str()))
        .collect()
}

pub(crate) fn get_icon_base64(app_name: &str) -> Option<String> {
    let png_data = crate::platform::app_icon_png(app_name)?;

    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_data);
    Some(format!("data:image/png;base64,{}", b64))
}

pub(crate) fn cache_missing_icons(state: &AppState, app_names: &[String]) -> bool {
    let missing: Vec<String> = {
        let icons = state.icons.lock().unwrap();
        app_names
            .iter()
            .filter(|name| !icons.contains_key(*name))
            .cloned()
            .collect()
    };

    if missing.is_empty() {
        return false;
    }

    let mut discovered = Vec::new();
    for name in &missing {
        if let Some(icon) = get_icon_base64(name) {
            discovered.push((name.clone(), icon));
        }
    }

    if discovered.is_empty() {
        return false;
    }

    let mut inserted_any = false;
    let mut icons = state.icons.lock().unwrap();
    for (name, icon) in discovered {
        if let std::collections::hash_map::Entry::Vacant(slot) = icons.entry(name) {
            slot.insert(icon);
            inserted_any = true;
        }
    }

    inserted_any
}

#[tauri::command]
pub fn get_installed_apps(state: State<'_, AppState>) -> Vec<InstalledApp> {
    let app_state = state.inner();
    let settings = app_state.settings.lock().unwrap();

    let browser_names = get_installed_browsers();
    let icons = app_state.icons.lock().unwrap();

    // Merge with settings (preserve order from settings)
    let mut result: Vec<InstalledApp> = Vec::new();
    // Each browser's profiles, read once.
    let mut profiles: std::collections::HashMap<&str, Vec<crate::profiles::Profile>> = Default::default();

    // First add apps from settings that are installed
    for entry in &settings.apps {
        if !browser_names.contains(&entry.name) {
            continue;
        }
        let profile_name = match &entry.profile {
            None => None,
            Some(id) => {
                let list = profiles.entry(&entry.name).or_insert_with(|| crate::profiles::list(&entry.name));
                // A profile that was removed in the browser isn't listed.
                let Some(profile) = list.iter().find(|p| &p.id == id) else { continue };
                Some(profile.name.clone())
            }
        };
        result.push(InstalledApp {
            name: entry.name.clone(),
            profile: entry.profile.clone(),
            profile_name,
            hotkey: entry.hotkey.clone(),
            icon: icons.get(&entry.name).cloned(),
            is_hidden: entry.is_hidden,
        });
    }

    // Then add newly discovered apps not in settings
    for name in &browser_names {
        if !settings.apps.iter().any(|a| a.is(name, None)) {
            result.push(InstalledApp {
                name: name.clone(),
                profile: None,
                profile_name: None,
                hotkey: None,
                icon: icons.get(name).cloned(),
                is_hidden: false,
            });
        }
    }

    result
}

#[tauri::command]
pub fn get_installed_app_count(_state: State<'_, AppState>) -> usize {
    get_installed_browsers().len()
}

#[tauri::command]
pub fn rescan_apps(app: tauri::AppHandle, state: State<'_, AppState>) {
    let browser_names = get_installed_browsers();
    let mut settings = state.settings.lock().unwrap();

    // Update installed status
    for entry in &mut settings.apps {
        entry.is_installed = browser_names.contains(&entry.name);
    }

    // Add new ones
    for name in &browser_names {
        if !settings.apps.iter().any(|a| a.is(name, None)) {
            settings.apps.push(crate::settings::AppEntry::new(name.clone(), None));
        }
    }

    crate::settings::save_settings(&settings);

    cache_missing_icons(state.inner(), &browser_names);
    app.emit("apps-updated", ()).ok();
}

/// A browser's profiles, for the Apps tab.
#[derive(Debug, Clone, Serialize)]
pub struct BrowserProfiles {
    pub app_name: String,
    pub profiles: Vec<ProfileChoice>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileChoice {
    pub id: String,
    pub name: String,
    /// Listed as its own entry in the picker.
    pub shown: bool,
}

/// The installed browsers with more than one profile, and which of those
/// profiles have their own entry.
#[tauri::command]
pub fn get_browser_profiles(state: State<'_, AppState>) -> Vec<BrowserProfiles> {
    let browser_names = get_installed_browsers();
    let settings = state.settings.lock().unwrap().clone();
    browser_names
        .into_iter()
        .filter_map(|app_name| {
            let profiles = crate::profiles::list(&app_name);
            if profiles.len() < 2 {
                return None;
            }
            let profiles = profiles
                .into_iter()
                .map(|p| ProfileChoice {
                    shown: settings.apps.iter().any(|a| a.is(&app_name, Some(&p.id))),
                    id: p.id,
                    name: p.name,
                })
                .collect();
            Some(BrowserProfiles { app_name, profiles })
        })
        .collect()
}

/// Gives a browser profile its own entry (after the browser's other
/// entries), or takes it away.
#[tauri::command]
pub fn set_profile_shown(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    app_name: String,
    profile: String,
    shown: bool,
) -> Result<(), String> {
    if shown && !crate::profiles::list(&app_name).iter().any(|p| p.id == profile) {
        return Err(format!("{app_name} has no such profile."));
    }
    let mut settings = state.settings.lock().unwrap();
    let exists = settings.apps.iter().any(|a| a.is(&app_name, Some(&profile)));
    if shown && !exists {
        let at = settings.apps.iter().rposition(|a| a.name == app_name).map_or(settings.apps.len(), |i| i + 1);
        settings.apps.insert(at, crate::settings::AppEntry::new(app_name, Some(profile)));
    } else if !shown {
        settings.apps.retain(|a| !a.is(&app_name, Some(&profile)));
    }
    crate::settings::save_settings(&settings);
    app.emit("apps-updated", ()).ok();
    Ok(())
}
