use serde::Serialize;
use tauri::Emitter;
use tauri::State;

use crate::apps::known_apps;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct InstalledApp {
    pub name: String,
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

    // First add apps from settings that are installed
    for entry in &settings.apps {
        if browser_names.contains(&entry.name) {
            result.push(InstalledApp {
                name: entry.name.clone(),
                hotkey: entry.hotkey.clone(),
                icon: icons.get(&entry.name).cloned(),
                is_hidden: entry.is_hidden,
            });
        }
    }

    // Then add newly discovered apps not in settings
    for name in &browser_names {
        if !settings.apps.iter().any(|a| &a.name == name) {
            result.push(InstalledApp {
                name: name.clone(),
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
        if !settings.apps.iter().any(|a| &a.name == name) {
            settings.apps.push(crate::settings::AppEntry {
                name: name.clone(),
                hotkey: None,
                is_installed: true,
                is_hidden: false,
            });
        }
    }

    crate::settings::save_settings(&settings);

    cache_missing_icons(state.inner(), &browser_names);
    app.emit("apps-updated", ()).ok();
}
