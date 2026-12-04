use std::collections::HashMap;
use std::sync::Mutex;

use crate::settings::Settings;

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub current_url: Mutex<String>,
    pub icons: Mutex<HashMap<String, String>>,
    /// Where the picker was last centered (physical pixels), so resizing it
    /// keeps it there.
    pub picker_center: Mutex<Option<(i32, i32)>>,
}

impl AppState {
    pub fn new(settings: Settings) -> Self {
        AppState {
            settings: Mutex::new(settings),
            current_url: Mutex::new(String::new()),
            icons: Mutex::new(HashMap::new()),
            picker_center: Mutex::new(None),
        }
    }
}
