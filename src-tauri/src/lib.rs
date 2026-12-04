mod apps;
mod commands;
mod devices;
mod platform;
mod settings;
mod state;
mod tray;

use commands::apps::{get_installed_apps, get_installed_app_count, rescan_apps};
use commands::browser::{
    copy_url_to_clipboard, factory_reset, get_current_url, is_default_browser, launch_browser,
    set_as_default_browser,
};
use commands::settings::{
    load_settings, reorder_apps, save_app_settings, set_app_hidden, set_app_hotkey,
    set_app_hotkeys,
};
use state::AppState;
use tauri::{Emitter, Listener, Manager};
use tauri_plugin_deep_link::DeepLinkExt;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // When this is the second LinkLane, it hands its arguments to the running
    // one and exits (see below). Windows lets the process that was just
    // started take the foreground, not the running LinkLane; this passes that
    // right on, so the picker or Preferences can come to the front.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        AllowSetForegroundWindow(ASFW_ANY).ok();
    }

    let settings = settings::load_settings();
    let app_state = AppState::new(settings);

    let builder = tauri::Builder::default();

    // Windows starts a new `linklane.exe <url>` for every link. The plugin has
    // to come first: it hands the arguments to the running LinkLane and ends
    // the new process before the other plugins start.
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
        match platform::url_from_args(&args) {
            Some(url) => handle_incoming_url(app, &url),
            // Started again from the Start menu: show something.
            None => tray::show_preferences(app),
        }
    }));

    builder
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Debug)
                // At debug level mDNS logs every packet, and rustls every
                // TLS handshake (one per link sent, linking and unlinking).
                .level_for("mdns_sd", log::LevelFilter::Info)
                .level_for("rustls", log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_installed_apps,
            get_installed_app_count,
            rescan_apps,
            launch_browser,
            get_current_url,
            copy_url_to_clipboard,
            is_default_browser,
            set_as_default_browser,
            factory_reset,
            load_settings,
            save_app_settings,
            reorder_apps,
            set_app_hidden,
            set_app_hotkey,
            set_app_hotkeys,
            resize_picker,
            devices::commands::get_devices,
            devices::commands::set_device_name,
            devices::commands::set_device_port,
            devices::commands::start_device_link,
            devices::commands::finish_device_link,
            devices::commands::cancel_device_link,
            devices::commands::set_devices_tab_open,
            devices::commands::allow_device_linking,
            devices::commands::cancel_incoming_device_link,
            devices::commands::unlink_device,
            devices::commands::send_to_device,
        ])
        .setup(|app| {
            // Hide from dock (agent app)
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // Pre-create a hidden preferences window so first open is instant.
            tray::create_preferences_window(&app.handle().clone());

            // Set up system tray
            tray::setup_tray(app)?;

            // Listen for deep-link URLs
            let handle = app.handle().clone();
            app.listen("deep-link://new-url", move |event| {
                if let Some(urls) = event.payload().strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    handle_incoming_url(&handle, urls);
                } else {
                    // Try parsing as JSON array of strings
                    if let Ok(urls) = serde_json::from_str::<Vec<String>>(event.payload()) {
                        if let Some(url) = urls.first() {
                            handle_incoming_url(&handle, url);
                        }
                    }
                }
            });

            // On a cold start macOS hands over the link before `setup` runs, so
            // the listener above never hears about it. The plugin keeps it.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                if let Some(url) = urls.first() {
                    handle_incoming_url(app.handle(), url.as_str());
                }
            }

            // On Windows the link that started LinkLane is in its arguments.
            #[cfg(windows)]
            if let Some(url) = platform::url_from_args(&std::env::args().collect::<Vec<_>>()) {
                handle_incoming_url(app.handle(), &url);
            }

            // Linked devices on the local network.
            match devices::Service::new(
                devices::default_dir(),
                std::sync::Arc::new(devices::commands::AppHooks(app.handle().clone())),
            ) {
                Ok(service) => {
                    service.start();
                    app.resources_table().add(devices::ShutdownGuard(service.clone()));
                    app.manage(service);
                }
                Err(e) => {
                    log::warn!("devices: not started: {e}");
                    app.manage(devices::commands::StartError(format!(
                        "Linked devices didn't start. {e}. Restart LinkLane to try again."
                    )));
                }
            }

            // Initial scan: populate installed apps + icons in background
            let handle2 = app.handle().clone();
            std::thread::spawn(move || {
                let state = handle2.state::<AppState>();
                let changed = rescan_apps_initial(&state);
                if changed {
                    handle2.emit("apps-updated", ()).ok();
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Say goodbye on the network, so other devices drop this one at
            // once (also before an update restarts LinkLane).
            if let tauri::RunEvent::Exit = event {
                if let Some(service) = app.try_state::<std::sync::Arc<devices::Service>>() {
                    service.stop_for_good();
                }
            }
        });
}

pub(crate) fn handle_incoming_url(app: &tauri::AppHandle, url: &str) {
    // Store URL in state
    let state = app.state::<AppState>();
    {
        let mut current = state.current_url.lock().unwrap();
        *current = url.to_string();
    }

    // Emit event to picker window
    app.emit("url-opened", url.to_string()).ok();

    show_picker(app);
}

pub(crate) fn show_picker(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("picker") {
        window.unminimize().ok();
        // Before showing, so the picker doesn't jump.
        if !place_on_cursor_monitor(app, &window) {
            window.center().ok();
        }
        window.show().ok();
        window.set_focus().ok();
    }
}

/// Centers the window on the monitor under the mouse pointer, in that
/// monitor's work area (without the taskbar or Dock). False when the pointer
/// or its monitor can't be found.
fn place_on_cursor_monitor(app: &tauri::AppHandle, window: &tauri::WebviewWindow) -> bool {
    let Ok(cursor) = app.cursor_position() else {
        return false;
    };
    let Ok(Some(monitor)) = app.monitor_from_point(cursor.x, cursor.y) else {
        return false;
    };
    let area = monitor.work_area();
    let center = (
        area.position.x + (area.size.width / 2) as i32,
        area.position.y + (area.size.height / 2) as i32,
    );
    *app.state::<AppState>().picker_center.lock().unwrap() = Some(center);
    center_window_on(window, center, monitor.scale_factor())
}

/// Moves the window so its middle is at `center`. `scale` is the scale of
/// the monitor `center` is on: the window's size is converted to it, as it may
/// be on a monitor with another scale now.
fn center_window_on(window: &tauri::WebviewWindow, center: (i32, i32), scale: f64) -> bool {
    let (Ok(size), Ok(current_scale)) = (window.outer_size(), window.scale_factor()) else {
        return false;
    };
    let size = size.to_logical::<f64>(current_scale).to_physical::<u32>(scale);
    let (x, y) = centered_on(center, (size.width, size.height));
    window
        .set_position(tauri::PhysicalPosition::new(x, y))
        .is_ok()
}

/// Sets the picker's height (logical pixels) and keeps it centered where
/// LinkLane placed it. Both the size and the place are absolute, so calls
/// that arrive out of order still end in the right spot.
#[tauri::command]
fn resize_picker(window: tauri::WebviewWindow, state: tauri::State<'_, AppState>, height: f64) {
    window
        .set_size(tauri::LogicalSize::new(250.0, height.max(120.0)))
        .ok();
    let center = *state.picker_center.lock().unwrap();
    if let (Some(center), Ok(scale)) = (center, window.scale_factor()) {
        center_window_on(&window, center, scale);
    }
}

/// Top-left corner that puts the middle of a window of `size` at `center`.
fn centered_on(center: (i32, i32), size: (u32, u32)) -> (i32, i32) {
    (center.0 - (size.0 / 2) as i32, center.1 - (size.1 / 2) as i32)
}

fn rescan_apps_initial(state: &AppState) -> bool {
    let browser_names = commands::apps::get_installed_browsers();
    {
        let mut settings = state.settings.lock().unwrap();

        for entry in &mut settings.apps {
            entry.is_installed = browser_names.contains(&entry.name);
        }

        for name in &browser_names {
            if !settings.apps.iter().any(|a| &a.name == name) {
                settings.apps.push(settings::AppEntry {
                    name: name.clone(),
                    hotkey: None,
                    is_installed: true,
                    is_hidden: false,
                });
            }
        }

        settings::save_settings(&settings);
    }

    // Populate icon cache at startup so picker/preferences can render real app icons.
    commands::apps::cache_missing_icons(state, &browser_names)
}

#[cfg(test)]
mod tests {
    use super::centered_on;

    #[test]
    fn puts_the_middle_of_the_window_on_the_center() {
        assert_eq!(centered_on((960, 516), (250, 300)), (835, 366));
    }

    #[test]
    fn works_left_of_and_above_the_main_monitor() {
        assert_eq!(centered_on((-1280, 500), (500, 600)), (-1530, 200));
    }
}
