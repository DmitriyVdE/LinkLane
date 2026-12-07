use std::process::Command;

/// Names of the apps in /Applications and ~/Applications, without `.app`.
pub fn installed_app_names() -> Vec<String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(r#"find ~/Applications /Applications -maxdepth 1 -iname "*.app" -prune -not -path "*/.*" 2>/dev/null || true"#)
        .output();

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            stdout
                .lines()
                .filter_map(|line| {
                    let path = std::path::Path::new(line.trim());
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_string())
                })
                .collect()
        }
        Err(_) => Vec::new(),
    }
}

/// The Mac's hardware UUID (`IOPlatformUUID`), to tell computers apart.
/// Migration Assistant copies files, not this.
pub fn machine_id() -> Option<String> {
    let out = Command::new("ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))
        .and_then(|line| line.split('"').nth(3))
        .map(str::to_string)
        .filter(|id| !id.is_empty())
}

/// The computer's name as set in System Settings → General → Sharing.
/// Asked once: it is shown often, and `scutil` is a process start. So a
/// rename in System Settings shows (and is announced) only after LinkLane
/// restarts; a name set in the Devices tab applies at once.
pub fn computer_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Mac".to_string())
    })
    .clone()
}

/// `/Applications` holds every app, so the names are filtered by the known
/// browsers.
pub fn lists_only_browsers() -> bool {
    false
}

/// The app's icon as a 64x64 PNG.
pub fn app_icon_png(app_name: &str) -> Option<Vec<u8>> {
    let app_path = format!("/Applications/{}.app", app_name);
    let home_app_path = format!(
        "{}/Applications/{}.app",
        std::env::var("HOME").unwrap_or_default(),
        app_name
    );

    let path = if std::path::Path::new(&app_path).exists() {
        app_path
    } else if std::path::Path::new(&home_app_path).exists() {
        home_app_path
    } else {
        return None;
    };

    // Use sips to extract icon as PNG via the app's icon file
    let icon_path = format!("{}/Contents/Resources", path);
    let plist_output = Command::new("defaults")
        .arg("read")
        .arg(format!("{}/Contents/Info", path))
        .arg("CFBundleIconFile")
        .output()
        .ok()?;

    let icon_name = String::from_utf8_lossy(&plist_output.stdout)
        .trim()
        .to_string();

    if icon_name.is_empty() {
        return None;
    }

    let icon_file = if icon_name.ends_with(".icns") {
        format!("{}/{}", icon_path, icon_name)
    } else {
        format!("{}/{}.icns", icon_path, icon_name)
    };

    if !std::path::Path::new(&icon_file).exists() {
        return None;
    }

    let tmp_png = format!("/tmp/linklane_icon_{}.png", app_name.replace(' ', "_"));

    let sips_result = Command::new("sips")
        .args(["-s", "format", "png", "-z", "64", "64", &icon_file, "--out", &tmp_png])
        .output()
        .ok()?;

    if !sips_result.status.success() {
        return None;
    }

    let png_data = std::fs::read(&tmp_png).ok()?;
    std::fs::remove_file(&tmp_png).ok();
    Some(png_data)
}

/// Opens `url` in the app. `browser_args` are flags for the browser itself:
/// a profile, a private window.
pub fn launch(app_name: &str, url: &str, browser_args: &[String], background: bool) {
    Command::new("open")
        .args(open_args(app_name, url, browser_args, background))
        .spawn()
        .ok();
}

fn open_args(app_name: &str, url: &str, browser_args: &[String], background: bool) -> Vec<String> {
    let mut args: Vec<String> = vec!["-a".to_string(), app_name.to_string()];

    if background {
        args.push("--background".to_string());
    }

    // `--new`: a running app only gets the flags as a new instance, which
    // hands them to the running one (checked for Chrome, Edge and Zen).
    if !browser_args.is_empty() {
        args.push("--new".to_string());
        args.push("--args".to_string());
        args.extend(browser_args.iter().cloned());
    }

    // URL must come last (after the browser's flags)
    args.push(url.to_string());
    args
}

/// Where the browser `app_name` keeps its profiles, under
/// `~/Library/Application Support`.
pub fn profile_source(app_name: &str) -> Option<crate::profiles::Source> {
    use crate::profiles::Family::{Chromium, Firefox};
    let (family, dir) = match app_name {
        "Google Chrome" => (Chromium, "Google/Chrome"),
        "Google Chrome Beta" => (Chromium, "Google/Chrome Beta"),
        "Google Chrome Dev" => (Chromium, "Google/Chrome Dev"),
        "Google Chrome Canary" => (Chromium, "Google/Chrome Canary"),
        "Chromium" => (Chromium, "Chromium"),
        "Microsoft Edge" => (Chromium, "Microsoft Edge"),
        "Microsoft Edge Beta" => (Chromium, "Microsoft Edge Beta"),
        "Microsoft Edge Dev" => (Chromium, "Microsoft Edge Dev"),
        "Microsoft Edge Canary" => (Chromium, "Microsoft Edge Canary"),
        "Brave Browser" => (Chromium, "BraveSoftware/Brave-Browser"),
        "Brave Browser Beta" => (Chromium, "BraveSoftware/Brave-Browser-Beta"),
        "Vivaldi" => (Chromium, "Vivaldi"),
        "Thorium" => (Chromium, "Thorium"),
        "Firefox" | "Firefox Developer Edition" | "Firefox Nightly" => (Firefox, "Firefox"),
        "Zen" | "Zen Browser" => (Firefox, "zen"),
        "LibreWolf" => (Firefox, "librewolf"),
        "Floorp" => (Firefox, "Floorp"),
        "Waterfox" => (Firefox, "Waterfox"),
        _ => return None,
    };
    Some(crate::profiles::Source { family, dir: dirs::data_dir()?.join(dir) })
}

pub fn is_default_browser() -> bool {
    log::debug!("is_default_browser: checking default HTTP handler via swift");

    let output = Command::new("swift")
        .args([
            "-e",
            r#"import AppKit; if let u = NSWorkspace.shared.urlForApplication(toOpen: URL(string: "http://eliostruyf.com")!), let b = Bundle(url: u)?.bundleIdentifier { print(b) } else { print("") }"#,
        ])
        .output();

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let handler = stdout.trim();
            log::debug!("is_default_browser: current handler = {:?}", handler);
            let result = handler == "com.eliostruyf.linklane";
            log::debug!("is_default_browser: result = {}", result);
            result
        }
        Err(e) => {
            log::debug!("is_default_browser: swift command failed: {}", e);
            false
        }
    }
}

pub fn set_as_default_browser() {
    // Try the CoreServices API (works on older macOS, shows confirmation dialog on Ventura+)
    Command::new("swift")
        .args([
            "-e",
            r#"import CoreServices
LSSetDefaultHandlerForURLScheme("http" as CFString, "com.eliostruyf.linklane" as CFString)
LSSetDefaultHandlerForURLScheme("https" as CFString, "com.eliostruyf.linklane" as CFString)"#,
        ])
        .output()
        .ok();

    // Also open System Settings to the Desktop & Dock pane where "Default web browser" lives
    // This ensures the user can confirm the selection on modern macOS
    Command::new("open")
        .arg("x-apple.systempreferences:com.apple.Desktop-Settings.extension")
        .spawn()
        .ok();
}

#[cfg(test)]
mod tests {
    use super::open_args;

    #[test]
    fn profile_flags_go_to_the_browser() {
        let args = ["--profile-directory=Profile 2".to_string()];
        assert_eq!(
            open_args("Google Chrome", "https://example.com", &args, false),
            ["-a", "Google Chrome", "--new", "--args", "--profile-directory=Profile 2", "https://example.com"]
        );
    }

    #[test]
    fn opens_the_url_in_the_app() {
        assert_eq!(
            open_args("Safari", "https://example.com", &[], false),
            ["-a", "Safari", "https://example.com"]
        );
    }

    #[test]
    fn private_and_background_flags_come_before_the_url() {
        assert_eq!(
            open_args("Google Chrome", "https://example.com", &["--incognito".to_string()], true),
            [
                "-a",
                "Google Chrome",
                "--background",
                "--new",
                "--args",
                "--incognito",
                "https://example.com"
            ]
        );
    }
}
