use tauri::State;

use crate::apps::known_apps;
use crate::state::AppState;

/// The URL LinkLane received last. The picker asks for it when it loads,
/// because on a cold start the `url-opened` event is sent before the picker
/// listens for it.
#[tauri::command]
pub fn get_current_url(state: State<'_, AppState>) -> String {
    state.current_url.lock().unwrap().clone()
}

/// Whether `url` can be handed to `open`. An empty string must never reach it:
/// `open -a <app> ""` opens the working directory (`/` for an app started by
/// macOS), so the browser shows `file:///` instead of the link.
pub(crate) fn is_launchable_url(url: &str) -> bool {
    let url = url.trim();
    !url.is_empty() && url::Url::parse(url).is_ok()
}

#[tauri::command]
pub fn launch_browser(
    app_name: String,
    profile: Option<String>,
    url: String,
    is_private: bool,
    is_background: bool,
) -> Result<(), String> {
    if !is_launchable_url(&url) {
        log::warn!("launch_browser: refusing to open {:?} in {}", url, app_name);
        return Err(format!("Not a URL LinkLane can open: {:?}", url));
    }

    let known = known_apps();
    let known_app = known.get(app_name.as_str());

    let private_arg = if is_private {
        known_app.and_then(|app| app.private_arg)
    } else {
        None
    };

    let final_url = match known_app.and_then(|app| app.convert_url) {
        Some(convert) => convert(&url),
        None => url,
    };

    let mut browser_args = Vec::new();
    if let Some(id) = &profile {
        // Only a profile the browser has: the id goes on its command line.
        if !crate::profiles::list(&app_name).iter().any(|p| &p.id == id) {
            return Err(format!("{app_name} doesn't have that profile any more."));
        }
        browser_args.extend(crate::profiles::launch_args(&app_name, id, private_arg.is_some()));
    }
    browser_args.extend(private_arg.map(String::from));

    crate::platform::launch(&app_name, &final_url, &browser_args, is_background);

    Ok(())
}

#[tauri::command]
pub fn copy_url_to_clipboard(app: tauri::AppHandle, url: String) -> bool {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(url).is_ok()
}

#[tauri::command]
pub fn is_default_browser() -> bool {
    crate::platform::is_default_browser()
}

#[tauri::command]
pub fn set_as_default_browser() {
    crate::platform::set_as_default_browser();
}

#[tauri::command]
pub fn factory_reset(app: tauri::AppHandle, state: State<'_, AppState>) {
    {
        let mut settings = state.settings.lock().unwrap();
        *settings = crate::settings::Settings::default();
        crate::settings::save_settings(&settings);
    }

    // Linked devices: name and port (links stay).
    use tauri::Manager;
    if let Some(devices) = app.try_state::<std::sync::Arc<crate::devices::Service>>() {
        if let Err(e) = devices.reset_preferences() {
            log::warn!("factory reset: {e}");
        }
    }

    // Fills the app list again (as at startup) and tells the windows: with an
    // empty list, reordering and hotkeys had nothing to save to until a restart.
    crate::commands::apps::rescan_apps(app, state);
}

#[cfg(test)]
mod tests {
    use super::is_launchable_url;

    #[test]
    fn refuses_an_empty_url() {
        assert!(!is_launchable_url(""));
        assert!(!is_launchable_url("   "));
    }

    #[test]
    fn refuses_text_that_is_not_a_url() {
        assert!(!is_launchable_url("example.com"));
        assert!(!is_launchable_url("/Users/someone"));
    }

    #[test]
    fn accepts_web_and_file_urls() {
        assert!(is_launchable_url("https://example.com/a?b=c#d"));
        assert!(is_launchable_url("http://localhost:5173"));
        assert!(is_launchable_url("file:///Users/someone/page.html"));
    }
}
