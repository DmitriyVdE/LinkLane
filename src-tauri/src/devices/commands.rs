//! Tauri commands and events for linked devices.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use super::{DevicesView, Hooks, Service};

/// Connects the device service to the app's windows.
pub struct AppHooks(pub AppHandle);

#[derive(Clone, Serialize)]
struct LinkCode<'a> {
    from: &'a str,
    code: &'a str,
}

impl Hooks for AppHooks {
    fn open_link(&self, url: &str) {
        crate::handle_incoming_url(&self.0, url);
    }

    fn show_code(&self, from: &str, code: &str) {
        crate::tray::show_preferences(&self.0);
        self.0.emit("device-link-code", LinkCode { from, code }).ok();
    }

    fn code_done(&self) {
        self.0.emit("device-link-code-done", ()).ok();
    }

    fn changed(&self) {
        self.0.emit("devices-changed", ()).ok();
    }
}

#[tauri::command]
pub fn get_devices(service: State<'_, Arc<Service>>) -> DevicesView {
    service.view()
}

#[tauri::command]
pub fn set_device_name(service: State<'_, Arc<Service>>, name: String) -> Result<(), String> {
    service.set_name(&name)
}

#[tauri::command]
pub fn set_device_port(service: State<'_, Arc<Service>>, port: Option<u16>) -> Result<(), String> {
    service.set_port(port)
}

#[tauri::command]
pub async fn start_device_link(service: State<'_, Arc<Service>>, id: String) -> Result<(), String> {
    let service = service.inner().clone();
    service.start_link(&id).await
}

#[tauri::command]
pub async fn finish_device_link(service: State<'_, Arc<Service>>, code: String) -> Result<(), String> {
    let service = service.inner().clone();
    service.finish_link(&code).await
}

#[tauri::command]
pub async fn cancel_device_link(service: State<'_, Arc<Service>>) -> Result<(), String> {
    let service = service.inner().clone();
    service.cancel_link().await;
    Ok(())
}

#[tauri::command]
pub async fn unlink_device(service: State<'_, Arc<Service>>, id: String) -> Result<(), String> {
    let service = service.inner().clone();
    service.unlink(&id).await
}

#[tauri::command]
pub async fn send_to_device(service: State<'_, Arc<Service>>, id: String, url: String) -> Result<(), String> {
    let service = service.inner().clone();
    service.send_link(&id, &url).await
}
