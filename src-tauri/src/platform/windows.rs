//! Windows. Browsers come from the registered-browser list in the registry
//! (`Clients\StartMenuInternet`), the same list Windows' default-apps settings
//! show. The installer adds LinkLane to that list (`windows/hooks.nsh`).

use std::process::Command;

use windows_registry::{Key, CLASSES_ROOT, CURRENT_USER, LOCAL_MACHINE};

/// The ProgId and registered-app name the installer writes.
const PROG_ID: &str = "LinkLaneURL";
const REGISTERED_APP: &str = "LinkLane";

/// Registered browsers that are not worth showing.
const SKIPPED_KEYS: [&str; 2] = [REGISTERED_APP, "IEXPLORE.EXE"];

/// Windows names that differ from the names in `apps::known_apps`, which
/// come from the macOS app bundles. The same name on both systems keeps the
/// private-window flags and lets settings mean the same thing.
const NAME_ALIASES: [(&str, &str); 4] = [
    ("Mozilla Firefox", "Firefox"),
    ("Brave", "Brave Browser"),
    ("Opera Stable", "Opera"),
    ("Opera GX Stable", "Opera GX"),
];

struct Browser {
    name: String,
    exe: String,
    /// Icon file and index, from `DefaultIcon` (`C:\path\app.exe,0`).
    icon: (String, i32),
}

/// Every browser registered on this computer. On Windows the list holds
/// only browsers, so unlike on macOS it is not filtered by the known apps.
pub fn installed_app_names() -> Vec<String> {
    browsers().into_iter().map(|b| b.name).collect()
}

/// An id of this Windows installation (`MachineGuid`), to tell computers
/// apart.
pub fn machine_id() -> Option<String> {
    LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Cryptography")
        .ok()?
        .get_string("MachineGuid")
        .ok()
        .filter(|id| !id.is_empty())
}

/// The computer's name: its full host name (`COMPUTERNAME` is the NetBIOS
/// name, cut to 15 characters and in capitals).
pub fn computer_name() -> String {
    use windows::core::PWSTR;
    use windows::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW};

    let mut len: u32 = 0;
    // Fails with "more data" and sets `len` to the size needed.
    unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, None, &mut len) }.ok();
    if len > 0 {
        let mut buf = vec![0u16; len as usize];
        if unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, Some(PWSTR(buf.as_mut_ptr())), &mut len) }.is_ok() {
            let name = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string())
}

pub fn lists_only_browsers() -> bool {
    true
}

/// The link in LinkLane's command line. Windows starts `linklane.exe <url>`
/// for a link, and `linklane.exe <path>` for an .htm or .html file, which
/// becomes a `file:` URL.
pub fn url_from_args<S: AsRef<str>>(args: &[S]) -> Option<String> {
    args.iter().skip(1).find_map(|arg| {
        let arg = arg.as_ref().trim();
        if let Ok(url) = url::Url::parse(arg) {
            if matches!(url.scheme(), "http" | "https" | "file") {
                return Some(arg.to_string());
            }
        }
        // `C:\page.html` parses as a URL with the scheme `c`, so paths are
        // checked after the schemes above.
        let path = std::path::Path::new(arg);
        if path.is_absolute() && path.is_file() {
            return url::Url::from_file_path(path).ok().map(String::from);
        }
        None
    })
}

fn browsers() -> Vec<Browser> {
    let lists = [
        (CURRENT_USER, r"Software\Clients\StartMenuInternet"),
        (LOCAL_MACHINE, r"SOFTWARE\Clients\StartMenuInternet"),
        (
            LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Clients\StartMenuInternet",
        ),
    ];

    let mut found: Vec<Browser> = Vec::new();
    for (hive, path) in lists {
        let Ok(list) = hive.open(path) else { continue };
        let Ok(keys) = list.keys() else { continue };
        for key_name in keys {
            if SKIPPED_KEYS
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&key_name))
            {
                continue;
            }
            let Ok(key) = list.open(&key_name) else {
                continue;
            };
            if let Some(browser) = browser_from_key(&key, &key_name) {
                if !found.iter().any(|b| b.name == browser.name) {
                    found.push(browser);
                }
            }
        }
    }

    if let Some(seshboard) = seshboard() {
        if !found.iter().any(|b| b.name == seshboard.name) {
            found.push(seshboard);
        }
    }

    found
}

fn browser_from_key(key: &Key, key_name: &str) -> Option<Browser> {
    let exe = command_exe(key)?;
    // The default value is the display name. A value starting with `@` is a
    // resource reference, not a name.
    let display = key
        .get_string("")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.starts_with('@'))
        .unwrap_or_else(|| key_name.to_string());
    let icon = default_icon(key).unwrap_or_else(|| (exe.clone(), 0));
    Some(Browser {
        name: canonical_name(&display),
        exe,
        icon,
    })
}

/// Seshboard is not a registered browser. It counts as installed when its
/// `seshboard:` link scheme is registered.
fn seshboard() -> Option<Browser> {
    let key = CLASSES_ROOT.open("seshboard").ok()?;
    let exe = command_exe(&key)?;
    let icon = default_icon(&key).unwrap_or_else(|| (exe.clone(), 0));
    Some(Browser {
        name: "Seshboard".to_string(),
        exe,
        icon,
    })
}

fn command_exe(key: &Key) -> Option<String> {
    let command = key.open(r"shell\open\command").ok()?.get_string("").ok()?;
    let exe = exe_from_command(&expand_env(&command))?;
    std::path::Path::new(&exe).exists().then_some(exe)
}

fn default_icon(key: &Key) -> Option<(String, i32)> {
    let value = key.open("DefaultIcon").ok()?.get_string("").ok()?;
    parse_icon_location(&expand_env(&value))
}

fn canonical_name(display: &str) -> String {
    NAME_ALIASES
        .iter()
        .find(|(windows, _)| *windows == display)
        .map(|(_, known)| known.to_string())
        .unwrap_or_else(|| display.to_string())
}

/// The program in a `shell\open\command` value: `"C:\a b\x.exe" -- "%1"`
/// gives `C:\a b\x.exe`.
fn exe_from_command(command: &str) -> Option<String> {
    let command = command.trim();
    let exe = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        let lower = command.to_ascii_lowercase();
        match lower.find(".exe") {
            Some(end) => &command[..end + 4],
            None => command.split_whitespace().next()?,
        }
    };
    let exe = exe.trim();
    (!exe.is_empty()).then(|| exe.to_string())
}

/// `C:\path\app.exe,-9` gives (`C:\path\app.exe`, -9); no index means 0.
fn parse_icon_location(value: &str) -> Option<(String, i32)> {
    let value = value.trim();
    let (path, index) = match value.rsplit_once(',') {
        Some((path, index)) => match index.trim().parse::<i32>() {
            Ok(index) => (path, index),
            Err(_) => (value, 0),
        },
        None => (value, 0),
    };
    let path = path.trim().trim_matches('"');
    (!path.is_empty()).then(|| (path.to_string(), index))
}

/// Replaces `%NAME%` with the environment variable, as Windows does for
/// `REG_EXPAND_SZ` values. Unknown names are left as they are.
fn expand_env(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(var) if !name.is_empty() => out.push_str(&var),
                    _ => out.push_str(&rest[start..start + end + 2]),
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// The browser's icon as a 64x64 PNG.
pub fn app_icon_png(app_name: &str) -> Option<Vec<u8>> {
    let browser = browsers().into_iter().find(|b| b.name == app_name)?;
    let (path, index) = &browser.icon;
    icon::png_from_file(path, *index, 64).or_else(|| icon::png_from_file(&browser.exe, 0, 64))
}

/// Opens `url` in the browser. `browser_args` are flags for the browser
/// itself: a profile, a private window. There is no way to open a window
/// behind the current one on Windows, so `background` is ignored.
pub fn launch(app_name: &str, url: &str, browser_args: &[String], _background: bool) {
    // Seshboard's own link, made by `apps::seshboard_url`, goes through the
    // shell so Seshboard handles it like any other `seshboard:` link.
    if url.to_ascii_lowercase().starts_with("seshboard:") {
        shell_open(url);
        return;
    }

    let Some(browser) = browsers().into_iter().find(|b| b.name == app_name) else {
        log::warn!("launch: {} is not a registered browser", app_name);
        return;
    };

    if let Err(e) = Command::new(&browser.exe)
        .args(launch_args(url, browser_args))
        // Shift+click opens a private window, and Firefox-based browsers that
        // start while Shift is down offer Troubleshoot Mode instead. Others ignore it.
        .env("MOZ_DISABLE_SAFE_MODE_KEY", "1")
        .spawn()
    {
        log::warn!("launch: could not start {}: {}", browser.exe, e);
    }
}

fn launch_args(url: &str, browser_args: &[String]) -> Vec<String> {
    let mut args = browser_args.to_vec();
    // URL must come last (after the browser's flags)
    args.push(url.to_string());
    args
}

/// Where the browser `app_name` keeps its profiles, found from its exe, so
/// the name it registered under doesn't matter.
pub fn profile_source(app_name: &str) -> Option<crate::profiles::Source> {
    let browser = browsers().into_iter().find(|b| b.name == app_name)?;
    profile_source_for(std::path::Path::new(&browser.exe), &dirs::data_local_dir()?, &dirs::data_dir()?)
}

/// Firefox-based browsers keep `profiles.ini` in `%APPDATA%\<folder>`.
/// Chromium ones are installed as `...\<vendor>\<product>\Application\x.exe`
/// and keep `User Data` in `%LOCALAPPDATA%\<vendor>\<product>` (or
/// `%LOCALAPPDATA%\<product>` for Vivaldi installed per user).
fn profile_source_for(
    exe: &std::path::Path,
    local: &std::path::Path,
    roaming: &std::path::Path,
) -> Option<crate::profiles::Source> {
    use crate::profiles::{Family, Source};
    let file = exe.file_name()?.to_str()?.to_ascii_lowercase();
    let firefox = match file.as_str() {
        "firefox.exe" => Some(r"Mozilla\Firefox"),
        "zen.exe" => Some("zen"),
        "librewolf.exe" => Some("librewolf"),
        "floorp.exe" => Some("Floorp"),
        "waterfox.exe" => Some("Waterfox"),
        _ => None,
    };
    if let Some(folder) = firefox {
        return Some(Source { family: Family::Firefox, dir: roaming.join(folder) });
    }
    if !matches!(file.as_str(), "chrome.exe" | "msedge.exe" | "brave.exe" | "vivaldi.exe" | "thorium.exe") {
        return None;
    }
    let product = exe.parent()?.parent()?;
    let vendor = product.parent()?.file_name()?;
    let product = product.file_name()?;
    [local.join(vendor).join(product).join("User Data"), local.join(product).join("User Data")]
        .into_iter()
        .find(|dir| dir.join("Local State").is_file())
        .map(|dir| Source { family: Family::Chromium, dir })
}

fn shell_open(target: &str) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let target = HSTRING::from(target);
    // ShellExecuteW returns a value above 32 when it worked.
    let result = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        log::warn!(
            "shell_open: ShellExecuteW failed with {}",
            result.0 as isize
        );
    }
}

/// Whether http and https both open LinkLane. Windows keeps the person's
/// choice in `UserChoice` (`UserChoiceLatest` on newer Windows 11 builds).
pub fn is_default_browser() -> bool {
    ["http", "https"]
        .iter()
        .all(|scheme| user_choice(scheme).as_deref() == Some(PROG_ID))
}

fn user_choice(scheme: &str) -> Option<String> {
    let base = format!(
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{}",
        scheme
    );
    // Newer Windows 11 builds keep the choice in `UserChoiceLatest\ProgId`
    // and leave the old `UserChoice` behind, so the newest place wins.
    [r"UserChoiceLatest\ProgId", "UserChoiceLatest", "UserChoice"]
        .iter()
        .find_map(|choice| {
            CURRENT_USER
                .open(format!(r"{}\{}", base, choice))
                .ok()?
                .get_string("ProgId")
                .ok()
                .filter(|p| !p.is_empty())
        })
}

/// Apps can't make themselves the default browser on Windows, so this opens
/// LinkLane's page in Settings, where the person picks it.
pub fn set_as_default_browser() {
    let per_user = CURRENT_USER
        .open(r"Software\RegisteredApplications")
        .and_then(|k| k.get_string(REGISTERED_APP))
        .is_ok();
    let target = if per_user {
        format!(
            "ms-settings:defaultapps?registeredAppUser={}",
            REGISTERED_APP
        )
    } else {
        format!(
            "ms-settings:defaultapps?registeredAppMachine={}",
            REGISTERED_APP
        )
    };
    shell_open(&target);
}

mod icon {
    use windows::core::BOOL;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO,
    };

    /// Extracts icon `index` of `path` (an .exe, .dll or .ico) at `size`
    /// pixels and encodes it as PNG.
    pub fn png_from_file(path: &str, index: i32, size: u32) -> Option<Vec<u8>> {
        let mut file_name = [0u16; 260];
        let wide: Vec<u16> = path.encode_utf16().collect();
        if wide.len() >= file_name.len() {
            return None;
        }
        file_name[..wide.len()].copy_from_slice(&wide);

        let mut icons = [HICON::default()];
        let extracted = unsafe {
            PrivateExtractIconsW(
                &file_name,
                index,
                size as i32,
                size as i32,
                Some(&mut icons),
                None,
                0,
            )
        };
        if extracted == 0 || extracted == u32::MAX || icons[0].is_invalid() {
            return None;
        }

        let rgba = unsafe { icon_rgba(icons[0], size) };
        unsafe { DestroyIcon(icons[0]).ok() };
        encode_png(&rgba?, size)
    }

    unsafe fn icon_rgba(icon: HICON, size: u32) -> Option<Vec<u8>> {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let color = read_bitmap(info.hbmColor, size);
        let mask = read_bitmap(info.hbmMask, size);
        delete_bitmap(info.hbmColor);
        delete_bitmap(info.hbmMask);

        let mut pixels = color?;
        // BGRA to RGBA.
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        // Old icons have no alpha channel; their mask says what is see-through
        // (white in the mask means transparent).
        if pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
            for (i, px) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let transparent = mask.as_ref().map(|m| m[i * 4] != 0).unwrap_or(false);
                px[3] = if transparent { 0 } else { 255 };
            }
        }
        Some(pixels)
    }

    unsafe fn read_bitmap(bitmap: HBITMAP, size: u32) -> Option<Vec<u8>> {
        if bitmap.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                // Negative: rows top to bottom.
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            size,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        let _: BOOL = DeleteDC(dc);
        (lines == size as i32).then_some(pixels)
    }

    unsafe fn delete_bitmap(bitmap: HBITMAP) {
        if !bitmap.is_invalid() {
            let _: BOOL = DeleteObject(HGDIOBJ(bitmap.0));
        }
    }

    fn encode_png(rgba: &[u8], size: u32) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().ok()?;
            writer.write_image_data(rgba).ok()?;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_computer_name() {
        let name = computer_name();
        assert!(!name.is_empty() && !name.contains('\0'), "{name:?}");
    }

    #[test]
    fn finds_the_exe_in_a_quoted_command() {
        assert_eq!(
            exe_from_command(r#""C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url "%1""#),
            Some(r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string())
        );
    }

    #[test]
    fn finds_the_exe_in_an_unquoted_command() {
        assert_eq!(
            exe_from_command(r"C:\Program Files\Internet Explorer\iexplore.exe %1"),
            Some(r"C:\Program Files\Internet Explorer\iexplore.exe".to_string())
        );
        assert_eq!(exe_from_command("   "), None);
    }

    #[test]
    fn splits_an_icon_location() {
        assert_eq!(
            parse_icon_location(r"C:\Program Files\Google\Chrome\Application\chrome.exe,0"),
            Some((
                r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
                0
            ))
        );
        assert_eq!(
            parse_icon_location(r#""C:\x\iexplore.exe",-9"#),
            Some((r"C:\x\iexplore.exe".to_string(), -9))
        );
        assert_eq!(
            parse_icon_location(r"C:\x\app.ico"),
            Some((r"C:\x\app.ico".to_string(), 0))
        );
    }

    #[test]
    fn uses_the_macos_names_for_known_browsers() {
        assert_eq!(canonical_name("Mozilla Firefox"), "Firefox");
        assert_eq!(canonical_name("Brave"), "Brave Browser");
        assert_eq!(canonical_name("Google Chrome"), "Google Chrome");
        assert_eq!(canonical_name("Some New Browser"), "Some New Browser");
    }

    #[test]
    fn expands_environment_variables() {
        std::env::set_var("LINKLANE_TEST_DIR", r"C:\Apps");
        assert_eq!(expand_env(r"%LINKLANE_TEST_DIR%\b.exe"), r"C:\Apps\b.exe");
        assert_eq!(
            expand_env(r"%LINKLANE_NOT_SET%\b.exe"),
            r"%LINKLANE_NOT_SET%\b.exe"
        );
        assert_eq!(expand_env("50% off"), "50% off");
    }

    #[test]
    fn reads_the_link_from_the_command_line() {
        assert_eq!(
            url_from_args(&["linklane.exe", "https://example.com/a?b=c"]),
            Some("https://example.com/a?b=c".to_string())
        );
        assert_eq!(url_from_args(&["linklane.exe"]), None);
        assert_eq!(url_from_args(&["linklane.exe", "--flag"]), None);
        assert_eq!(
            url_from_args(&[
                "linklane.exe",
                r"C:\does
ot\exist.html"
            ]),
            None
        );
    }

    #[test]
    fn turns_an_html_file_into_a_file_url() {
        let dir = std::env::temp_dir().join("linklane-test-args");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("page.html");
        std::fs::write(&file, "<p>hi</p>").unwrap();
        let url = url_from_args(&["linklane.exe", file.to_str().unwrap()]).unwrap();
        assert!(url.starts_with("file:///"), "{}", url);
        assert!(url.ends_with("/linklane-test-args/page.html"), "{}", url);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn browser_flags_come_before_the_url() {
        let flags = ["--profile-directory=Profile 1".to_string(), "--incognito".to_string()];
        assert_eq!(
            launch_args("https://example.com", &flags),
            ["--profile-directory=Profile 1", "--incognito", "https://example.com"]
        );
        assert_eq!(launch_args("https://example.com", &[]), ["https://example.com"]);
    }

    #[test]
    fn finds_where_a_browser_keeps_its_profiles() {
        use crate::profiles::Family;
        let root = std::env::temp_dir().join(format!("linklane-profiles-{}", std::process::id()));
        let (local, roaming) = (root.join("Local"), root.join("Roaming"));
        for dir in [r"Google\Chrome\User Data", r"Vivaldi\User Data"] {
            std::fs::create_dir_all(local.join(dir)).unwrap();
            std::fs::write(local.join(dir).join("Local State"), "{}").unwrap();
        }
        let chrome = profile_source_for(
            std::path::Path::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            &local,
            &roaming,
        )
        .unwrap();
        assert_eq!((chrome.family, chrome.dir), (Family::Chromium, local.join(r"Google\Chrome\User Data")));
        let vivaldi = profile_source_for(&local.join(r"Vivaldi\Application\vivaldi.exe"), &local, &roaming).unwrap();
        assert_eq!(vivaldi.dir, local.join(r"Vivaldi\User Data"));
        let firefox = profile_source_for(
            std::path::Path::new(r"C:\Program Files\Mozilla Firefox\firefox.exe"),
            &local,
            &roaming,
        )
        .unwrap();
        assert_eq!((firefox.family, firefox.dir), (Family::Firefox, roaming.join(r"Mozilla\Firefox")));
        // Not installed for this user (no Local State), or not a known browser.
        let edge = std::path::Path::new(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
        assert!(profile_source_for(edge, &local, &roaming).is_none());
        assert!(profile_source_for(std::path::Path::new(r"C:\Apps\Other\other.exe"), &local, &roaming).is_none());
        std::fs::remove_dir_all(&root).ok();
    }
}
