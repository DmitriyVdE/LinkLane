//! Windows support comes in a later PR. These stubs keep the build working.

pub fn installed_app_names() -> Vec<String> {
    Vec::new()
}

pub fn app_icon_png(_app_name: &str) -> Option<Vec<u8>> {
    None
}

pub fn launch(_app_name: &str, _url: &str, _private_arg: Option<&str>, _background: bool) {}

pub fn is_default_browser() -> bool {
    false
}

pub fn set_as_default_browser() {}
